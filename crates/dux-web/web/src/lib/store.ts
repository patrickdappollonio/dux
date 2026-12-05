import { useSyncExternalStore } from "react"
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
import { git } from "./git"
import {
  projectsApi,
  ProjectsApiError,
  type PatchProjectBody,
} from "./projectsApi"
import { type AttachedBlocker, AttachedError } from "./attached"
import {
  type DeleteBranchAnswers,
  type ExistingBranchConflict,
  existingBranchConflict,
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
import { discardConfirmation, discardOutcome } from "./discardOutcome"
import { terminalsApi } from "./terminalsApi"
import { tabsApi } from "./tabsApi"
import { browseApi } from "./browseApi"
import { ConfigChangedError, SetChangedError, configApi } from "./configApi"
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
  ChangesFetchError,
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
import { attentionCountForSurface } from "./attention"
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
} from "./agentTabs"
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
import { isImagePreviewPath } from "./editorPreview"
import { newClientId } from "./uid"
import { assertNever } from "./assertNever"
import {
  matchOwner,
  ownerRefFromWire,
  ownerSessionId,
  type TerminalOwnerRef,
} from "./terminalOwner"
import {
  noteTerminalRow,
  noteTerminalRows,
  ownerHasTerminal,
  terminalRowOf,
  spineListsTerminal,
  terminalRowTabs,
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
  AcceptedOperation,
  BranchChoiceView,
  BranchWarningView,
  InspectKind,
  ChangedFileView,
  ConnState,
  DirEntryView,
  EventsServerMessage,
  MacroView,
  OperationView,
  ProjectShortcutListView,
  ProjectWorktreeEntryView,
  LeftoverFolderView,
  PrKeyView,
  SessionView,
  StartupLogContent,
  StartupLogEntry,
  TerminalView,
} from "./types"
import {
  changesQuietReason,
  sessionLabel,
  supportsBranchGit,
  workspaceProjectId,
} from "@/lib/agentWorkspace"
import { lastPageControl } from "@/lib/pageControl"
import { setEditorSurface } from "@/lib/pageSeat"
import {
  renameBlockedReason,
  renamePayload,
} from "@/lib/renameAgent"

// Who a companion terminal belongs to, defined in `lib/terminalOwner.ts`
// alongside the exhaustive switches that consume it and re-exported here for
// the `from "@/lib/store"` imports. Every consumer switches on `kind` and ends
// that switch in `assertNever`; there is deliberately no bare-id accessor, so
// no owner kind can be silently ignored by session-shaped code.
export type { TerminalOwnerRef } from "./terminalOwner"

// What the editor is rooted at: an agent's worktree, or the directory a
// terminal was spawned in. Re-exported so the many `from "@/lib/store"` editor
// imports keep working.
export type { EditorRoot } from "./editorRoot"

// The currently-streamed target: either an agent session or a companion
// terminal. An agent target carries a `sessionId` for session-scoped UI (the
// breadcrumb, changed files); a terminal target carries its OWNER, which is a
// session or a project, and a project terminal has no session context at all.
export type SelectedTarget =
  // An agent tab. `tabId` is the session's `slot_tab_id` for the session-slot
  // tab; an extra tab carries
  // its own id. The streamed PTY and all per-tab UI resolve from `tabId`, while
  // session-scoped UI keeps using `sessionId`.
  | { kind: "agent"; sessionId: string; tabId: string }
  | TerminalTarget

// The mobile hub-&-spoke shell shows one screen at a time: the project/session
// hub ("home"), the focused terminal, or the changed-files view. Desktop never
// reads this; it renders all three panes at once.
export type MobileScreen = "home" | "terminal" | "changes"

// A route the URL names but the workspace cannot resolve: an agent that is gone,
// or a terminal that has closed, with the owner the address names it under so
// the screen can offer a new terminal there.
export type RouteNotFound =
  | { kind: "agent"; sessionId: string }
  | { kind: "terminal"; terminalId: string; owner: TerminalOwnerRef }

/** Which of the two first-load screens the dialog is showing. */
export type FirstLoadScreen = "welcome" | "whats_new"

/**
 * Which set of startup-command runs the log viewer is showing: one agent's own
 * runs, or every run across every agent of a project. The TS mirror of
 * `dux_core::startup::StartupCommandLogScope`, which is the one place the two
 * meanings are defined; the server serves each scope from its own route.
 */
export type StartupLogsScope = "agent" | "project"

/**
 * The open first-load dialog. ONE dialog serves both screens; only the text and
 * the two buttons differ, so this carries the union of what either needs.
 */
export interface FirstLoadDialogState {
  screen: FirstLoadScreen
  /**
   * True when this is THIS LAUNCH's automatic screen (the server offered it in
   * the bootstrap document). Closing an automatic screen DISMISSES it; the
   * server records the version as seen in SQLite, settling it for the TUI too.
   * An on-demand open from the app menu is `false` and dismisses nothing:
   * looking something up is not the same as acknowledging this launch's screen.
   */
  automatic: boolean
  /** The release notes, for the what's-new screen. Null while loading, or when
   *  the screen is the welcome one. */
  notes: ReleaseNotesView | null
  /** An in-flight on-demand notes fetch. The automatic screen never loads: the
   *  server already had the notes in hand before offering the screen. */
  loading: boolean
  /** A failed on-demand fetch, shown in place of the body. Also toasted, so a
   *  failure is never silent. */
  error: string | null
}

// The name-input dialog (one component, two modes) targets either a fresh agent
// in a project or a fork of an existing session. The shared draft/randomize/
// generated/pending state below drives both; only the dispatch target differs.
export type CreateAgentTarget =
  | { kind: "new"; projectId: string }
  | { kind: "fork"; sessionId: string }
  // `projectId: null` is the REFERENCE-FIRST shape: opened from the global
  // command, no project is chosen and none is asked for. dux works out which
  // project the reference belongs to on submit. `Some` is the project-first
  // shape, opened from a project's own menu, which behaves exactly as before.
  | { kind: "pr"; projectId: string | null }

// A from-PR create the server will only make on a review copy, with the
// warning it showed (in parts, so names are chips) and whether the user has
// agreed to exactly that.
export interface ReviewCopyAsk {
  warned: string
  warning: Prose
  agreed: boolean
}

// The file pending discard-confirmation, or null. `untracked` drives the
// dialog's warning copy (a tracked file is restored from HEAD; an untracked
// file is permanently deleted). Derived from the file's git status at the moment
// the affordance is clicked; the server independently re-derives and re-validates
// it, so this is only a UI hint.
export interface DiscardTarget {
  sessionId: string
  path: string
  untracked: boolean
  // The row as it was when the dialog opened. The dialog is worded from it
  // and sends its kind, because that is what the user is confirming; a live
  // row that has since changed kind closes the dialog instead.
  row: ChangedFileView
}

// Where the agent this client is creating will land, which is what makes a new
// session in the next spine recognizable as ours (see `armCreateFocus`).
//
// A tagged pair rather than a nullable project id: a nullable field spells
// "standalone" and "the project could not be resolved" the same way, and a
// caller that cannot resolve a project must skip arming rather than arm a token
// that grabs the next standalone agent to appear.
export type CreateFocusScope =
  | { kind: "project"; projectId: string }
  | { kind: "standalone" }
  // A clone makes its project and then its agent, so nothing about the request
  // can recognize the agent: another client may clone the same address, and a
  // blank name is resolved on the server. The clone's operation record names
  // it instead, and follows the agent's create to its own outcome, so the
  // token lives exactly as long as the operation. `request` tells this
  // submit's replies from a later submit's; `opId` is the record, null until
  // the 202 names it; `created` is every id the record has named so far;
  // `finished` is set once the record has an outcome.
  | {
      kind: "clone"
      request: number
      opId: string | null
      created: string[]
      finished: boolean
    }

/** The clone dialog's form. Null while the dialog is closed. */
export interface CloneProjectForm {
  /** Which opening of the dialog this is, so a reply to an earlier opening
   * cannot write into this one. */
  openId: number
  url: string
  path: string
  /** Whether the user has typed in the destination, after which the address
   * stops choosing it. */
  pathEdited: boolean
  /** The folder the destination defaults into, once the server has answered. */
  startFolder: string | null
  name: string
  randomize: boolean
  generatedName: string | null
  namePending: boolean
  submitting: boolean
  /** The sentence a refused submit came back with. */
  error: string | null
  /** Set when the dialog is offering a pull request's repository; the address
   * is then the server's to build and is shown, not edited. */
  pr: CloneProjectPr | null
}

// The changed-files request state machine for the selected session, and the one
// source of changed-files data in the app.
//
//   - `idle`    nothing selected (or the slice was cleared, e.g. a 404).
//   - `loading` a fetch is in flight for `sessionId`.
//   - `loaded`  `staged`/`unstaged` are current for `sessionId` at `rev`.
//   - `error`   the last fetch failed; `error` carries why. Self-heals on the
//               next `session.changes` event (which always refetches in this
//               state, side-stepping the `rev > undefined` trap).
//
// Consumers trust the slice only while `sessionId` equals their own. `rev` is
// monotonic per session; an older `rev` is dropped as an out-of-order reply.
export type ChangesPhase = "idle" | "loading" | "loaded" | "error"

export interface ChangesSlice {
  sessionId: string | null
  phase: ChangesPhase
  rev: number
  staged: ChangedFileView[]
  unstaged: ChangedFileView[]
  error: string | null
}

// The branch listing behind the "Change base branch" picker: loading while the
// server fetches origin, the branches once it answers (with whether origin was
// fetched just now, and why not), or the reason it could not list them.
export type ChangeBaseBranchListing =
  | { kind: "loading" }
  | {
      kind: "loaded"
      branches: BranchChoiceView[]
      fetched: boolean
      fetchError: string | null
    }
  | { kind: "failed"; message: string }

// A tiny external store backed by `useSyncExternalStore`. A single module-level
// `EventsSocket` (`/ws/events`) feeds it: resource-change events plus the
// connection id and status frames (surfaced as sonner toasts). Every action is a
// REST `/api/v1/*` call. The PTY byte stream is NOT kept in React state nor on
// this socket; each focused terminal attaches to its own dedicated `PtySocket`
// (`lib/ptySocket.ts`).

export interface DuxState {
  // The workspace "spine": projects, sessions, and the core-computed sidebar
  // grouping, fetched once and pushed thereafter. A server that does not push,
  // or a frame this client cannot read, falls back to re-fetching on the coarse
  // change events. `null` until the first document lands, with every consumer
  // falling back to empty lists in that window.
  spine: Spine | null
  // The build-static and config-derived document: providers, macros, palette
  // commands, welcome tips, version, UI flags, global env. Re-fetched on a
  // `config.changed` event, and `null` until the first fetch lands, with every
  // consumer falling back to a sensible default in that window.
  bootstrap: Bootstrap | null
  // Set to true synchronously when boot runs (at module load). Tests wait on
  // this as a settled signal.
  booted: boolean
  conn: ConnState
  // Sticky "the events socket is not connected" flag behind `OfflineOverlay`.
  // Distinct from `conn`, which re-enters "connecting" between drops and would
  // flicker the modal off on every retry: this latches on a drop and clears
  // only on `open`. False during the first boot connect, with nothing lost yet.
  offline: boolean
  /// What the events socket is doing about the connection: which attempt failed
  /// or is in flight, when the next one is due, and whether it has stopped
  /// trying. Published by the socket, never derived here; null until it has
  /// something to say. The offline overlay is the only reader.
  reconnectPlan: ReconnectPlanEvent | null
  selectedTarget: SelectedTarget | null
  // THEATER MODE: the focused pane fills the surface and every piece of dux's
  // own chrome around it leaves. A property of the POSITION, not of the app: it
  // rides the address as a modifier, it is restored per pane from the browser's
  // local storage on selection, and losing input ownership of the pane takes it
  // away (see `noteTheaterOwnershipLost`). Never true with nothing focused.
  theater: boolean
  // The desktop layout theater is temporarily overriding, captured on the way
  // in and put back on the way out. `null` whenever theater is off, and also
  // while theater is on if the page BOOTED into it: nothing was ever on screen
  // to capture, so leaving lands on the stored preferences as they stand.
  theaterLayout: TheaterLayoutSnapshot | null
  // Derived from `selectedTarget`: the owning session id. Session-scoped UI
  // (breadcrumb, changed files, statusbar) reads this so it keeps working
  // whether an agent or one of its terminals is focused. Kept in `state` (not
  // recomputed per snapshot) so `getSnapshot` stays referentially stable.
  selectedSessionId: string | null
  // Bumped on every reconnect/force-reconnect so the focused TerminalPane
  // remounts and re-subscribes. The reconnect replaces the server-side provider
  // with a new PtyClient; the old PtyClient's byte forwarder is dead, so an
  // already-focused pane (same target id) must re-issue `subscribe` to attach to
  // the new provider. Folded into the pane's React key alongside the target id.
  terminalEpoch: number
  /// The compose drafts, keyed by target id (an agent tab id or a terminal id).
  ///
  /// They live here rather than in the pane because a Retry bumps
  /// `terminalEpoch` and remounts it, and Retry is what a user reaches for after
  /// a bad network, with an unsent message typed. Keyed rather than single, so
  /// switching agents keeps each pane's draft; an entry is dropped only when its
  /// target leaves the spine.
  composeDrafts: Record<string, string>
  commitTarget: string | null
  commitDraft: string
  // The message each agent's Commit was closed on without committing, given
  // back when it opens again for that agent. In this page's memory only, and
  // dropped once committed or once the agent leaves the spine.
  commitDrafts: Record<string, string>
  deleteTarget: string | null
  // The companion terminal id pending close confirmation, or null. Mirrors the
  // TUI, which ALWAYS confirms terminal deletion (the running process is killed).
  deleteTerminalTarget: string | null
  // The project or standalone terminal row pending close confirmation, every
  // tab of it, or null.
  deleteTerminalRowTarget: string | null
  // The tab pending close confirmation, or null. Closing always confirms.
  // Closing a tab ends it, closing the tab in the session slot hands the slot
  // to the leftmost other tab, and closing the agent's last live tab
  // detaches the agent (which stays in Projects, reopenable).
  closeTabTarget: { sessionId: string; tabId: string } | null
  // The tab pending stop confirmation, or null. Stopping keeps the tab, dormant;
  // stopping the agent's last running tab detaches the agent.
  stopTabTarget: { sessionId: string; tabId: string } | null
  // The agent pending the POLITE detach confirmation, or null. Distinct from
  // `closeTabTarget`: detaching ends the agent's processes and leaves the tab
  // and the agent in the list, where closing destroys the tab for good. Raised
  // by the agent row menu's Detach agent.
  stopAgentTarget: string | null
  // The agent pending the FORCED stop confirmation, or null. Its own target
  // rather than a mode on `stopAgentTarget`, because the two dialogs promise
  // different things and both can be reached from the same session. Raised by
  // the Task Manager's row for an agent's first tab.
  forceStopAgentTarget: string | null
  // The agent pending the recreate-working-copy confirmation, or null. Raised
  // by the agent row menu, and only for a managed agent whose directory is
  // gone: the act is destructive about what was in that directory, so it asks
  // first like every other destructive act.
  recreateWorkingCopyTarget: string | null
  // Session ids with a tab-create request in flight, so the strip's "+" disables
  // until it resolves (a double-click can't spawn two tabs). The per-agent tab
  // cap still guards the server; this is the common-case UX guard.
  createTabInFlight: string[]
  // The terminal rows whose new tab is being created, so the + cannot make two.
  addRowTabInFlight: string[]
  // Tab ids the user explicitly started from their dormant card, kept only for
  // the gap between the server accepting that start and the spine reporting
  // what came of it. It lets the pane mount over a tab still reporting no live
  // process, so the card does not sit in front of a launch already on its way.
  // See `markTabStarted`; every other launch needs no entry here.
  startedDormantTabs: string[]
  // The first tab whose run ended cleanly while this client was looking at it.
  // It rests on the idle screen instead of relaunching under the user who just
  // quit it, until a press starts it or the selection moves to another tab
  // (`setState` drops it then), after which selecting the agent starts it as
  // usual. See `settleSlotTabExit`.
  endedInViewTab: string | null
  // The unstaged file pending discard confirmation, or null. The TUI confirms
  // every discard (it's destructive); the web mirrors that.
  discardTarget: DiscardTarget | null
  globalEnvOpen: boolean
  // Stale-save state, shaped like the macro editor's: the version the dialog read, a
  // refused edit to reseed from (null: the bootstrap), the refusal, a remount counter.
  globalEnvVersion: string | null
  globalEnvDraft: Record<string, string> | null
  globalEnvConflict: string | null
  globalEnvEpoch: number
  // Which opening of the dialog is on screen: a refusal answering an earlier
  // opening is kept aside rather than put back over the newer edit.
  globalEnvSession: number
  globalEnvRejected: Record<string, string> | null
  projectSettingsTarget: string | null
  // The agent (session) whose startup-command / project-env editor is open, or
  // null. Both edit the agent's PROJECT (env and startup command are
  // project-scoped in dux; there is no per-agent env), surfaced from the agent
  // menu for quick access (mirroring the TUI's per-agent palette commands). The
  // dialog resolves the owning project from the session id.
  agentStartupCommandTarget: string | null
  agentEnvTarget: string | null
  // The entity whose startup-command log viewer is open, or null. The log list
  // and the displayed file are fetched over REST into the fields below.
  //
  // `startupLogsTarget` is a session id in "agent" scope and a project id in
  // "project" scope, matching `dux_core::startup::StartupCommandLogScope`. It
  // is a separate field rather than a tagged target so agent-scope callers keep
  // reading a plain id.
  startupLogsScope: StartupLogsScope
  startupLogsTarget: string | null
  startupLogsEntries: StartupLogEntry[]
  startupLogsSelected: StartupLogContent | null
  startupLogsLoading: boolean
  startupLogsError: string | null
  // The project whose read-only info modal is open, or null (closed). Pure
  // presentation of existing ViewModel data, no wire command, no git read.
  projectInfoTarget: string | null
  // The agent (session id) whose read-only info modal is open, or null (closed).
  // Like `projectInfoTarget`, pure presentation of existing ViewModel data.
  agentInfoTarget: string | null
  // The agent (session id) whose force-recreate confirmation is open, or null
  // (closed). Confirmed via ConfirmForceReconnectDialog because a forced
  // reconnect abandons the provider's current conversation for a fresh one.
  forceReconnectTarget: string | null
  // The pending existing-branch attach confirmation, or null (closed). The
  // server refused an unconfirmed create whose name matches an existing branch;
  // this carries the retry params so the confirm re-POSTs with
  // `use_existing_branch: true`. Confirmed via ConfirmUseExistingBranchDialog so
  // an agent never silently adopts an existing branch's history.
  existingBranchTarget: {
    projectId: string
    name: string
    copyChanges: boolean | undefined
    location: "local" | "remote"
  } | null
  addProjectOpen: boolean
  cloneProject: CloneProjectForm | null
  /** The standalone-agent folder picker. It shares the `browse*` slice with the
   * add-project picker, which is right: only one folder picker is open at a
   * time, and the browsing itself is the same act. What differs is what
   * happens to the folder you choose. */
  standaloneAgentPickerOpen: boolean
  /** The projects offered as folder shortcuts in the standalone-agent picker,
   * as the server built them; null until they arrive, which holds the list's
   * room, and an empty list when they could not be listed, which draws none. */
  standaloneProjectShortcuts: ProjectShortcutListView | null
  // Why the picker was opened: "add" (the default) or "init" (the split
  // button's "Initialize a repository…" entry). The intent's ONLY effect is a
  // header hint in the dialog; the primary-action ladder does the real work
  // either way. Cleared on close.
  addProjectIntent: "add" | "init"
  browsePath: string
  browseEntries: DirEntryView[]
  browseLoading: boolean
  // Branch pre-flight for the add-project flow. The reply lands here keyed by
  // `path`, so a stale reply for a previously-selected repo is ignored. A null
  // `warning` beside a resolved `path` means the repo is on its default branch
  // and there is no warning step; null overall means nothing is selected.
  projectPathInspection: {
    path: string
    // Path classification from the server ("repo" | "bare" | "repo_subdir" |
    // "plain"). Defaults to "repo" while loading / on error / under version
    // skew, so no init or blocked panel appears before inspection confirms it.
    kind: InspectKind
    // The enclosing repository root when `kind` is "repo_subdir" and the
    // server could name one; null inside git's internal directory.
    repoRoot: string | null
    // Starter-.gitignore candidates found in a "plain" folder.
    gitignoreCandidates: string[]
    currentBranch: string | null
    warning: BranchWarningView | null
    // `false` when the repo is a fresh `git init` with no commits (unborn HEAD).
    // Defaults to `true` while loading / on error so the "no commits" offer only
    // appears once inspection confirms it.
    hasCommits: boolean
    error: string | null
    loading: boolean
  } | null
  removeProjectTarget: string | null
  // The project pending a destructive cascade-delete confirmation, or null. The
  // cascade removes the project, its agents, AND their worktrees from disk
  // (delete_worktrees=true); the plain keep-worktrees variant uses
  // `removeProjectTarget` above. Only offered for real projects, so unlike
  // `removeProjectTarget` this routes through the vanish guard.
  deleteProjectTarget: string | null
  // The project pending a default-branch checkout confirmation, or null. The
  // checkout moves the source checkout's HEAD, so the web confirms first (the
  // TUI runs it straight from a deliberate palette/keybinding action).
  checkoutDefaultBranchTarget: string | null
  // The project whose base branch is being changed, or null (closed). Opening
  // it requests the branch listing, which fetches origin first, so
  // `changeBaseBranchListing` starts loading and fills when the reply lands.
  changeBaseBranchTarget: string | null
  changeBaseBranchListing: ChangeBaseBranchListing
  // Whether the Projects list (app menu → "Projects…") is open. Every project
  // dialog opens over it, and closing one lands back on it.
  projectsDialogOpen: boolean
  // The project whose managed worktrees are being browsed for adoption, or null
  // (closed). The dialog requests the listing on open; `attachWorktreeEntries`
  // holds the server's classification and `attachWorktreeLoading` drives the
  // spinner until the `project_worktrees` reply lands. Mirrors the TUI's
  // `new-agent-from-worktree` picker.
  attachWorktreeTarget: string | null
  attachWorktreeEntries: ProjectWorktreeEntryView[]
  // The left-over folders the same listing reports: folders git let go of
  // whose delete could not finish. Filled and cleared with the entries.
  attachWorktreeLeftovers: LeftoverFolderView[]
  attachWorktreeLoading: boolean
  // True when the Worktrees dialog was reached by drilling through the project
  // picker, which is when a Back control makes sense: it returns to the project
  // list. Opened straight from a project's own menu there is nothing above it,
  // so no Back is offered and Cancel is the only way out.
  attachWorktreeFromPicker: boolean
  // The worktree pending a delete confirmation, or null. Carries the whole entry
  // (not just its path) so the confirmation can name the branch and say whether
  // there is uncommitted work to lose without re-deriving either.
  deleteWorktreeTarget: { projectId: string; entry: ProjectWorktreeEntryView } | null
  // The left-over folder pending a delete confirmation, or null. Carries the
  // whole row so the confirmation can name its kept branches and their
  // provenance.
  deleteLeftoverTarget: { projectId: string; folder: LeftoverFolderView } | null
  // Managed-worktree counts per project id for the project picker's row labels,
  // or null before the first answer lands. Fetched when the picker opens in the
  // worktree intent, not kept live: it is a label, not a live view.
  projectWorktreeCounts: Record<string, number> | null
  // The name-input dialog target: a fresh agent in a project, a fork of an
  // existing session, or null (closed). One dialog component switches on `kind`.
  createAgentTarget: CreateAgentTarget | null
  // The session pending a rename, or null. The dialog pre-fills the current
  // title (or empty, so the placeholder shows the branch name).
  renameTarget: string | null
  renameDraft: string
  // The dialog's "Also rename the git branch" box, unticked on every open.
  renameBranch: boolean
  // A rename request is on its way. Save waits for it, because a second request
  // races the first to the server and the loser is refused as already running.
  renamePending: boolean
  // The session pending a provider swap, or null. The dialog pre-selects the
  // session's current provider; the swap takes effect on the next launch
  // (mirroring the TUI's `change-agent-provider`, which never kills a running
  // agent; it changes the provider for the next reconnect).
  changeProviderTarget: string | null
  // The session pending a manual pull-request attach (pin), or null. The
  // dialog holds one text field for the raw reference; the draft lives here
  // (like renameDraft) so the input stays fully store-controlled.
  attachPullRequestTarget: string | null
  attachPullRequestDraft: string
  // The agent whose Pull requests dialog is open, or null. Keyed to the
  // agent, so the dialog closes itself when the agent leaves the spine.
  pullRequestsTarget: string | null
  // New-agent dialog state lives in the store so the input is fully
  // store-controlled: the server's generated-name reply fills it through a
  // callback, never a set-state-in-effect. `createAgentGeneratedName` is the
  // last name the server generated, so an uncheck clears the input only while
  // it still equals that name, and is null once the user edits away from it.
  createAgentDraft: string
  createAgentRandomize: boolean
  //   - `createAgentCopyChanges`: the "Copy uncommitted changes from the
  //     project checkout" checkbox. Seeded from the bootstrap's config default
  //     when the dialog opens; only "new" mode surfaces it (forks always copy,
  //     the other flows never do).
  createAgentCopyChanges: boolean
  createAgentGeneratedName: string | null
  //   - `createAgentPrInput`: the raw PR reference (URL, `#123`, or `123`) for
  //     the "From PR" mode. Free text (NOT agent-name-sanitized); the server
  //     parses it against the project's GitHub remote. Empty in the other modes.
  createAgentPrInput: string
  //   - `createAgentNamePending`: a generate-name request is in flight. Drives
  //     the dialog's spinner and disables the input so a late reply can never
  //     clobber text the user typed in the meantime. Explicit rather than
  //     inferred from an empty draft, so manually clearing the input doesn't
  //     fake a phantom "generating" state.
  createAgentNamePending: boolean
  //   - `createAgentReviewCopy`: set when the server refused a from-PR create
  //     because it would need a review copy nobody agreed to. The reopened
  //     dialog shows `warning` beside an unticked box; `warned` goes back with
  //     the agreement so the server can tell this copy from a different one.
  createAgentReviewCopy: ReviewCopyAsk | null
  // The Task Manager (the app menu's "Task Manager…"). Lists every running agent
  // tab and companion terminal with its CPU/memory/process count, and stops each
  // on demand (agents detach and can be reconnected; terminals are destroyed).
  // The rows are derived live from the spine joined to the polled stats, so the
  // dialog needs no state beyond this open flag.
  taskManagerOpen: boolean
  // Whether the "Force stop everything…" confirmation (nested inside the Task
  // Manager) is up.
  // Every stop confirms, the bulk one most of all: it ends every agent and
  // terminal at once.
  stopAllOpen: boolean
  // The Monaco config.toml editor (the app menu's "Edit config file…"). `configEditorOpen`
  // gates the modal; the raw text is fetched into `configEditorContent` on open
  // so the editor seeds from a settled value (no set-state-in-effect).
  // `configEditorLoading` drives the load spinner; `configEditorError` shows the
  // server's inline validation/parse message when a save is rejected, WITHOUT
  // closing the modal so the user can fix the TOML.
  configEditorOpen: boolean
  configEditorContent: string
  configEditorLoading: boolean
  configEditorError: string | null
  /// The token the open editor's read was given; its save carries it back.
  configEditorToken: string | null
  /// Set when a save met a file that changed on disk since it was read: the
  /// server's sentence, shown with the choice to reload or keep editing.
  configEditorConflict: string | null
  // The Preferences dialog (the app menu's "Preferences…"). Its rows seed from
  // the bootstrap document; the store holds only what an opening hands it.
  customizeWebappOpen: boolean
  /// The topic the dialog opens on, or null for its own first topic.
  customizeWebappTopic: SettingTopic | null
  /// Unsaved edits a Back set aside, which the dialog opens with, by config key.
  customizeWebappDraft: PreferencesDraft | null
  /// Bumped on every opening, so the dialog's form mounts afresh for each.
  customizeWebappEpoch: number
  // The one first-load dialog (first-run welcome / post-upgrade what's-new).
  // Null when closed. ONE dialog serves both screens; they differ only in text
  // and buttons, so the shape is shared. See `FirstLoadDialogState`.
  firstLoad: FirstLoadDialogState | null
  // Set the moment THIS session dismisses an automatic first-load screen, so a
  // later `config.changed` refetch that still carries the (not yet cleared)
  // pending screen cannot pop it straight back up. Purely a re-open guard: the
  // durable record is the server's SQLite row.
  firstLoadDismissed: boolean
  // The editing session the macro dialog opens on: the saved list, or edits
  // it comes back with. Null while closed or before the bootstrap loads, when
  // the editor waits for it. Its version is sent with the save, so a list that
  // changed since is refused.
  macrosDialogOpen: boolean
  macrosDraft: MacrosEdit | null
  // The server's sentence while a refused save's notice is on screen.
  macrosConflict: string | null
  // Bumped whenever the draft is reseeded under an open dialog, so the editor
  // remounts with it.
  macrosDraftEpoch: number
  // Which opening of the editor is on screen, as `globalEnvSession` is.
  macrosEditSession: number
  // The Providers dialog: loaded from GET /api/v1/providers so it sees both
  // shipped defaults and live usage, and saved in one PUT /api/v1/providers.
  providersDialogOpen: boolean
  providersLoading: boolean
  providersReloading: boolean
  providersLoadError: string | null
  providersSaving: boolean
  providersDraft: ProvidersEdit | null
  providersConflict: string | null
  providersDrivenRefusal: string | null
  providersDraftEpoch: number
  // Which screen the mobile shell is showing. DERIVED from the route, never kept
  // independently of it: no focused target is home, a focused target is the
  // terminal screen, and the changes screen is a `/changes` suffix on the
  // target's hash. Desktop maintains it the same way and simply ignores it.
  mobileScreen: MobileScreen
  // Set when the URL names an agent this workspace does not have, or a terminal
  // that has closed, which happens on a stale bookmark and on pressing Back onto
  // something that has since gone. The surfaces render `RouteNotFoundScreen`
  // for it rather than quietly pretending the link said nothing. Null whenever
  // the route resolves.
  routeNotFound: RouteNotFound | null
  // Optimistic overlay for the flat model's GLOBAL agent order: the complete list
  // of session ids in the just-dragged order, cleared once the spine confirms it.
  pendingAgentOrder: string[] | null
  // Optimistic overlay for the terminals' GLOBAL order: the complete
  // list of terminal ids (any owner) in the just-dragged order, cleared once the
  // spine confirms it. Mirrors `pendingAgentOrder` exactly (see `reorderTerminals`).
  pendingTerminalOrder: string[] | null
  // The layout each agent's stack is in on this page, keyed by session id. No
  // entry means the agent is being opened, and its opening rule decides (see
  // `resolveStackOpening`); the entry is dropped whenever the agent is arrived
  // at again, so every opening is judged afresh.
  stackLayouts: Record<string, ComputerLayout>
  // The dock terminal last in front, per agent. Mirrored into this device's
  // stack memory, so a reload keeps it while the terminal lives.
  stackTerminals: Record<string, string>
  // The provider tab this page last showed on top of each agent's stack.
  stackTabs: Record<string, string>
  // Optimistic overlay for project and standalone terminals' places in the
  // agents list, keyed by terminal id: the agent each row now sits after (null
  // for the top), each dropped once the spine shows it (see
  // `placeTerminalsInList`).
  pendingTerminalPlacement: Record<string, string | null>
  // Each terminal row's tabs in the order just dragged, by row id, until the
  // workspace has caught up with it (see `reorderTerminalRow`).
  pendingRowTabOrder: Record<string, PendingRowTabOrder>
  // Optimistic overlay for an agent's tab strip, keyed by session id: the complete
  // list of its tab ids in the just-dragged order, cleared once the spine confirms
  // it (see `reorderTabs`).
  pendingTabOrder: Record<string, PendingTabOrder>
  // Optimistic overlay for a session's slot pointer, keyed by session id: the
  // tab a slot-tab close just promoted, and the tab that close destroyed. The
  // DELETE's answer is the only thing that knows this until the next spine, and
  // the difference is user-visible, so it is held rather than waited on.
  //
  // Retired by the closed tab, not the promoted one: see
  // `reconcilePendingSlotTab`.
  pendingSlotTab: Record<string, PendingSlotTab>
  // While an agent-create this client started is in flight: the session ids
  // that existed at submit, plus where the new agent will land. Creation has no
  // per-client reply, so the new agent is recognized as the id matching `scope`
  // that was not in `knownIds`. Only the arming client reacts, so nobody else
  // is yanked off what they are viewing. Null when nothing awaits focus.
  // `armedAt` (epoch ms) bounds the token by `CREATE_FOCUS_TTL_MS`: a create
  // that never lands would otherwise mis-focus the next matching session.
  pendingCreateFocus: {
    knownIds: string[]
    scope: CreateFocusScope
    armedAt: number
  } | null
  // Explicit project expand/collapse choices, keyed by project id. A project not
  // present here falls back to its default (open when it has agents). The sidebar
  // reads this so a collapse survives re-renders, and creating an agent under a
  // collapsed project can force it open (see `focusNewlyCreatedSession`).
  projectOpen: Record<string, boolean>
  // The flat agent list's display sort, persisted server-side in
  // `config.ui.agent_sort` so it survives restarts and every client agrees.
  // This field is the optimistic override (null follows config), reconciled by
  // `applyBootstrap`; the effective mode is
  // `agentSort ?? bootstrap.agent_sort ?? "active"`. A drag flips it to
  // "manual" so the dropped order sticks.
  agentSort: FlatSortKey | null
  // The shared search query filtering the flat agent/terminal list on both
  // surfaces. Empty string shows everything.
  agentSearch: string
  // Whether the launcher's New dialog (every way to create something) is open,
  // and which step it opened on: its list, or the agent-picking step behind
  // "New terminal for an agent" on its own, as the launcher corner's menu opens it.
  newLauncherOpen: boolean
  newLauncherStep: "list" | "pick-agent"
  // Whether the New-agent picker dialog is open. The picker is the home for agent
  // creation and every project action now that there are no project headers.
  newAgentPickerOpen: boolean
  // How the New-agent picker was opened, so it can guide the right creation flow:
  // "new" (pick project + provider + Create), "from_pr" (pick a project to create
  // an agent from a PR), or "from_worktree" (pick a project to adopt an existing
  // worktree). The New dialog and the cog menu set this; a bare open defaults to
  // "new".
  newAgentPickerIntent: "new" | "from_pr" | "from_worktree"
  // When set, the picker lists ONLY these project ids. Used when a pull-request
  // reference matched several projects (one repository checked out twice):
  // showing every project there would bury the two that actually have it.
  newAgentPickerOnlyIds: string[] | null
  // A pull-request reference the user has already typed, held across a trip
  // through the picker so the project they choose completes it rather than
  // reopening an empty field.
  pendingPrReference: string | null
  // A resolve is in flight, so the dialog's Create button shows it is working
  // and cannot be pressed twice.
  createAgentPrResolving: boolean
  // A new agent's create is out and the server has not said yet whether it
  // started or why not, so the form stays up, busy, until it does: a name that
  // is an existing branch's is asked about over the form, which keeps what was
  // typed and its own history entry.
  createAgentSubmitting: boolean
  // A field-level refusal shown under the reference input, or null. Used for
  // the refusals dux can make WITHOUT asking the server: today that is a bare
  // number with no project chosen, which names no repository, so there is
  // nothing for a resolve to look for.
  createAgentPrError: string | null
  // The generation of the ONE resolve this dialog is waiting for, or null when
  // it is waiting for none.
  //
  // A resolve is a git call per project, so it can still be out after the user
  // cancels, retargets or submits a different reference. A reply acts only when
  // its generation is still current: checking merely that some pull-request
  // dialog is open would create an agent from a reference already replaced.
  createAgentPrRequestId: number | null
  // Whether the desktop sidebar is expanded; false is the icon rail. It lives
  // here rather than in `SidebarProvider` because theater has to hold it still:
  // with the panel unmounted, the primitive's keyboard toggle would flip the
  // state behind the mode's back. The provider is controlled from here, so the
  // store owns the persistence too (`persistSidebarOpen`).
  sidebarOpen: boolean
  sidebarWidth: string
  // Optimistic override for the Changes pane's visibility (desktop). `null`
  // follows the persisted config (`bootstrap.show_changes_pane`); the palette and
  // the Changes actions menu set an explicit bool for instant feedback. The
  // toggle persists to config via the server; this clears once the broadcast
  // confirms (or on command error / disconnect, which roll it back).
  changesPaneOverride: boolean | null
  // Whether the person opened the Changes pane while the computer layout is
  // shown on a window narrower than the breakpoint, where it starts closed.
  // Page memory only: it never touches the stored preference.
  changesPaneNarrowShown: boolean
  // The Changes panel's current width as a percentage of the desktop panel
  // group (0..100), lifted out by its onLayoutChange so the header above can
  // mirror it as a right-hand spacer. Mirroring the percentage rather than
  // pixels is what keeps that alignment right at any zoom or window size.
  //
  // Runtime-only and not persisted: this reports the split, never decides it.
  changesPanePercent: number
  // Optimistic override for the touch terminal-keys bar. `null` follows the
  // persisted config (`bootstrap.mobile_accessory_bar`); the top menu's and the
  // action cluster's keys toggle set an explicit bool for instant feedback. Reconciled
  // against the next bootstrap exactly like `changesPaneOverride` above, and
  // rolled back (with a toast) when the settings PATCH fails.
  mobileAccessoryBarOverride: boolean | null
  // Per-PTY ownership verdicts from mounted TerminalPanes, keyed by pty id.
  // The pane is the freshest source, learning handovers from `pty.owner` ahead
  // of the next spine refetch, so it overrides the spine in both directions.
  // "mine" is the pane's live belief, not a server receipt: it starts as the
  // pane's optimistic foreground guess. An entry lives only as long as the
  // pane's socket; without one, `AgentTabView.input_owner` takes over.
  ptyOwnership: Record<string, "mine" | "elsewhere">
  // This client's own live PTY-socket connection ids, one per mounted pane with
  // an open socket. A spine tab whose `input_owner` is not in this set is owned
  // by some other connection. Deliberately the PTY-socket id space, not the
  // events-socket `X-Connection-Id`: ownership is recorded per PTY socket
  // server-side and the `pty.owner` frames already speak this id space.
  ownPtyConnIds: Record<string, true>
  // The session whose code-editor overlay is open, the file to auto-open on
  // launch (null = none preselected), and the view it opens in: "file" (editable
  // Monaco buffer) or "diff" (read-only Monaco DiffEditor, HEAD vs working copy).
  // The editor always operates on the SELECTED session, so opening it selects
  // that session first and reuses the existing changed-files broadcast for its
  // file list. Null = overlay closed.
  editorTarget: {
    root: EditorRoot
    initialPath: string | null
    initialMode: EditorViewMode
  } | null
  // The editor's live position and the source of the URL's editor suffix: whose
  // editor is open, and the active tab's mode and path (a null path is an
  // editor open with no file). Distinct from `editorTarget`, a one-shot mount
  // seed: this tracks every active-tab change so `currentRoute()` can serialize
  // where the editor actually is. Null while the editor is closed.
  editorRoute: {
    root: EditorRoot
    mode: EditorViewMode
    path: string | null
    // How the active file is being looked at, in canonical form (see
    // `canonicalEditorView`); absent when there is nothing beyond mode and
    // path to say. Its `line` and `top` are a one-shot arrival from an
    // address, cleared by `editorConsumeArrival` once the editor has gone
    // there.
    view?: EditorViewState
  } | null
  // True while this tab is the standalone editor surface: `App()` renders
  // `StandaloneEditorShell` and `EditorOverlay` stands down, so the two can
  // never both mount an `EditorBody` over the same files. Seeded from the boot
  // address and kept in line with the URL by `applyUrlRoute`, which is what
  // makes the standalone header's plain anchor back into the app work.
  standaloneEditor: boolean
  // Per-ROOT editor tab metadata (pure client state; the heavy Monaco buffers
  // live in the `EditorBody` component, keyed by tab id). Keyed by `rootKey`,
  // not by a bare id: agent ids and terminal ids come from different counters,
  // so only the namespaced key keeps two editors apart. A root absent here has
  // no tabs (not yet opened, or cleared when its target vanished).
  editorTabs: Record<string, EditorTabsState>
  // Counts the files opened or brought to the front in an editor, so the
  // phone's editor can hide its explorer on a preview tab replaced in place,
  // which keeps its tab id. A landing on the file already in front (a dialog
  // closing lands the route again) and a rename count nothing.
  editorFileOpens: number
  // The tab pending the dirty-close confirmation (destructive-confirm
  // pattern), or null. Closing a NON-dirty tab skips this and closes directly.
  editorCloseTabTarget: { root: EditorRoot; tabId: string } | null
  // The root of a STANDALONE editor tab whose target vanished while a buffer
  // was dirty, or null. Set instead of tearing the editor down, because the
  // root that could have saved that text is exactly what is gone: the tab
  // stays up so the text can be read and copied out, and the confirm behind
  // this is what discards it. Every other vanish leaves silently but says so
  // (see `endVanishedStandaloneEditor`).
  editorTargetGone: EditorRoot | null
  // Changed-files state for the selected session (see `ChangesSlice`). The single
  // source for changed-files data: replaces the global `viewModel.changed_files`
  // broadcast, which a second client could clobber.
  changes: ChangesSlice
}

// Which view the code editor opens in (and toggles between): the editable Monaco
// buffer, or the read-only Monaco diff (HEAD vs working copy). Opening a changed
// file defaults to "diff"; the file tree / edit actions default to "file".
export type EditorViewMode = "file" | "diff"

// Is there a browser around this module at all? False only for a build-time
// render outside one: `website/src/figure/` imports this module under plain
// Node, where `localStorage`, `location` and `window` do not exist. Under jsdom
// and in a browser it is true and nothing below changes.
const hasBrowser = typeof window !== "undefined"

// The expanded sidebar width is drag-resizable and persisted across reloads.
// 18rem gives agent names room beside the PR and status badges; a persisted
// width wins over it.
const SIDEBAR_WIDTH_KEY = DIVIDER_STORAGE_KEYS.sidebarWidth

// The Changes panel's mount-time size, in percent. Shared by the panel's own
// `defaultSize` and the store's initial `changesPanePercent`, so the header's
// spacer is already the right width on the very first frame, before any layout
// callback has fired.
export const CHANGES_PANE_DEFAULT_PERCENT = 26
// The panel's own `minSize`, and the floor below which a released split is not
// worth remembering: a pane restored under this would come back unusable.
export const CHANGES_PANE_MIN_PERCENT = 14

// The terminal panel's own floor, and therefore the widest the Changes pane may
// ever be remembered as: a stored split that squeezed its neighbour under this
// could not be applied and would be silently clamped on every load.
export const TERMINAL_PANE_MIN_PERCENT = 30
export const CHANGES_PANE_MAX_PERCENT = 100 - TERMINAL_PANE_MIN_PERCENT

// What the Changes split mounts at: the width the user last released the
// divider on, or the default.
//
// Read live, never captured at module load. The panel unmounts when the pane is
// hidden and comes back at its `defaultSize`, so a constant frozen at page load
// would overwrite whatever the user has dragged to since.
export function changesPaneMountPercent(): number {
  if (!hasBrowser) return CHANGES_PANE_DEFAULT_PERCENT
  return readStoredPanePercent(
    DIVIDER_STORAGE_KEYS.changesPanePercent,
    CHANGES_PANE_DEFAULT_PERCENT,
    CHANGES_PANE_MIN_PERCENT,
    CHANGES_PANE_MAX_PERCENT,
  )
}

// The sidebar's expanded/collapsed preference, at the cookie name and lifetime
// the shadcn primitive uses. Written on every toggle and read at boot, so a
// sidebar left collapsed comes back collapsed, and so a page that booted
// straight into theater has something to land on when it leaves.
const SIDEBAR_OPEN_COOKIE = "sidebar_state"
const SIDEBAR_OPEN_COOKIE_MAX_AGE = 60 * 60 * 24 * 7
export const SIDEBAR_DEFAULT_OPEN = true

function loadSidebarOpen(): boolean {
  // Same two hazards as the write below, plus a third: anything at all can be
  // in a cookie jar, so only the two values this ever writes are believed.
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
  // No `document` under the website's Node-side figure renderer, and a browser
  // with cookies blocked throws on the write. Losing the memory is the whole
  // cost either way.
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

// The width the page loaded with, which is what a double-click on the sidebar's
// edge restores. The Changes divider's double-click restores its own mount
// size, so this is the same promise on the other side.
export const SIDEBAR_INITIAL_WIDTH = loadSidebarWidth()

// One-time cleanup: the diff line-number toggle (and its persisted preference)
// went away when the web diff moved to Monaco, which manages its own gutters.
// Drop the orphaned key so it can't linger or be misread by a future feature.
if (hasBrowser) localStorage.removeItem("dux:show-diff-line-numbers")

// The `/ws/events` topic for one session's changed files.
function changesTopic(sessionId: string): string {
  return `session:${sessionId}:changes`
}

// A cleared changed-files slice (nothing selected, no data).
function emptyChanges(): ChangesSlice {
  return {
    sessionId: null,
    phase: "idle",
    rev: 0,
    staged: [],
    unstaged: [],
    error: null,
  }
}

// A fresh slice for `sessionId` entering its loading window. `rev: 0` so the
// first successful response (rev >= 1 from the server) always applies.
function loadingChanges(sessionId: string): ChangesSlice {
  return {
    sessionId,
    phase: "loading",
    rev: 0,
    staged: [],
    unstaged: [],
    error: null,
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
  createTabInFlight: [],
  addRowTabInFlight: [],
  startedDormantTabs: [],
  endedInViewTab: null,
  discardTarget: null,
  globalEnvOpen: false,
  globalEnvVersion: null,
  globalEnvDraft: null,
  globalEnvConflict: null,
  globalEnvEpoch: 0,
  globalEnvSession: 0,
  globalEnvRejected: null,
  projectSettingsTarget: null,
  agentStartupCommandTarget: null,
  agentEnvTarget: null,
  startupLogsScope: "agent",
  startupLogsTarget: null,
  startupLogsEntries: [],
  startupLogsSelected: null,
  startupLogsLoading: false,
  startupLogsError: null,
  projectInfoTarget: null,
  agentInfoTarget: null,
  forceReconnectTarget: null,
  existingBranchTarget: null,
  addProjectOpen: false,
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
  attachWorktreeLoading: false,
  attachWorktreeFromPicker: false,
  deleteWorktreeTarget: null,
  deleteLeftoverTarget: null,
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
  createAgentCopyChanges: true,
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

// The screen and the not-found flag are DERIVED from the focused target, never
// tracked beside it, so a patch that changes the target settles both in the same
// commit: clearing the target lands on home, focusing one lands on the terminal
// screen, and either way the route now resolves so nothing is missing. A patch
// that states `mobileScreen` or `routeNotFound` outright wins, which is how the
// changes screen opens and how a URL naming a deleted agent is recorded.
function setState(patch: Partial<DuxState>): void {
  const next = { ...state, ...patch }
  // An editor tab acts as the page that opened it only while it is one.
  if (next.standaloneEditor !== state.standaloneEditor) {
    setEditorSurface(next.standaloneEditor)
  }
  // Arriving at an agent opens it afresh: whatever layout it was left in on
  // this page is forgotten, and the opening rule (memory, the address, a
  // stopped agent's terminal) decides again.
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
    // A tab resting on its idle screen stays resting while the view moves
    // within its own agent, to another of its tabs or into its dock: none of
    // that is asking for the tab again. An explicit request says so in the
    // patch.
    const sameAgent =
      target != null &&
      state.selectedSessionId !== null &&
      (target.kind === "agent"
        ? target.sessionId === state.selectedSessionId
        : target.owner.kind === "session" && target.owner.sessionId === state.selectedSessionId)
    if (!("endedInViewTab" in patch) && !sameAgent) {
      next.endedInViewTab = null
    }
    // The tab this page last showed for an agent, which stays on top of its
    // stack while typing goes to the dock, and comes back after a reload.
    if (target?.kind === "agent" && state.stackTabs[target.sessionId] !== target.tabId) {
      next.stackTabs = { ...next.stackTabs, [target.sessionId]: target.tabId }
      writeStackMemory(target.sessionId, { tab: target.tabId })
    }
    // A phone shows the part the selection names, so whatever it lands on is the
    // view this device left the agent in, however it got there.
    if (target != null && isMobileViewport()) rememberPhoneView(target)
  }
  const held = heldFirstTab(next)
  if (held !== null && next.endedInViewTab !== held) next.endedInViewTab = held
  state = next
  emit()
  // Every position change (a selection, the typing target, an editor buffer or
  // its dirty flag, a rename in the spine) passes through here.
  refreshTabTitle()
}

function rememberPhoneView(target: SelectedTarget): void {
  const sessionId = target.kind === "agent" ? target.sessionId : ownerSessionId(target.owner)
  if (sessionId === null) return
  const view: PhoneView = target.kind === "agent" ? "agent" : "terminals"
  if (readStackMemory(sessionId).view !== view) writeStackMemory(sessionId, { view })
}

// The one rule that keeps a dormant first tab from starting on sight once the
// view or the workspace changes under the user: while the selected agent's first
// tab is dormant beside a running terminal of its own, it is held resting, so
// neither that terminal ending nor a layout bringing the agent on screen starts
// it. Only an explicit act does: its Start (which latches it started) or
// selecting the agent from the list once nothing of its own is running. Both
// shells read the hold through `dormantTabNeedsCard`.
function heldFirstTab(s: DuxState): string | null {
  const sessionId = s.selectedSessionId
  if (sessionId === null || s.spine === null) return null
  const session = s.spine.sessions.find((x) => x.id === sessionId)
  if (session === undefined) return null
  const slot = slotTabIdOf(sessionId, session, s.pendingSlotTab)
  const tab = session.tabs.find((t) => t.id === slot)
  if (slot === undefined || tab === undefined || tab.has_live_process) return null
  if (s.startedDormantTabs.includes(slot)) return null
  const terminalRunning = s.spine.terminals.some(
    (t) => t.owner.kind === "session" && t.owner.session_id === sessionId,
  )
  return terminalRunning ? slot : null
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

// The external-store snapshot accessor `useSyncExternalStore` consumes. Exported
// so unit tests can read the live state after dispatching an action (there is no
// React harness in this test setup); production code reads it only via `useDux`.
export function getSnapshot(): DuxState {
  return state
}

// Seed the store directly, for a render that has no server to fetch from: the
// marketing site's static figure runs at build time under plain Node, where
// `boot()` is skipped. Deliberately a thin pass-through to `setState`, so the
// seeded state settles through the same derivation a live patch does. It opens
// no socket and fires no fetch.
export function seedStaticSnapshot(patch: Partial<DuxState>): void {
  setState(patch)
}

// The app socket's URL, from the one helper every socket URL comes from.
// Off-browser there is no page to derive it from and no socket will ever be
// opened (`boot()` is skipped), so the placeholder only has to keep the
// `EventsSocket` constructor happy.
const eventsSocketUrl = hasBrowser ? wsUrl("/ws/events") : "ws://localhost/ws/events"

// The single JSON socket for the whole app (`/ws/events`), separate from the
// per-PTY byte sockets (`lib/ptySocket.ts`). It carries resource-change events
// (changed files, spine, config) and the control frames (`connected` id,
// `status`/`status_cleared` toasts), and owns the connection-state UX (the
// status-bar indicator). Exported so tests can drive
// its callbacks / inspect its interest set; connected on boot.
export const eventsSocket = new EventsSocket(eventsSocketUrl, {
  preflight: sameDuxBeforeReconnect,
})

// App-wide coarse topics, subscribed once at module load: added to the interest
// set immediately (sent on the first open, re-sent on every reconnect), so the
// bootstrap and spine refetches ride one channel with no per-feature subscribe
// site.
eventsSocket.subscribe(["sessions", "projects", "config"])

// PAGE LIFECYCLE for the app-wide socket. `pagehide` closes it (a page held in
// the bfcache with an open socket is evicted anyway, and the server keeps a
// phantom connection until its next send fails), `pageshow` and Chromium's
// `resume` reopen it plain, and `freeze` parks it. It lives as long as the page
// does, so the registration is never retired.
registerPageLifecycle(eventsSocket)
registerPageRevisit(refreshChangesOnRevisit)

function handleStatusEvent(event: EventsServerMessage): void {
  if (event.tone === "error") setState({ ...clearPendingClientIntent() })
  if (!statusToastAllowed(event.scope, state.standaloneEditor)) return
  if (event.tone === "error") {
    // The same refusal again, replayed after the question was already put to
    // the user, would stack a long toast over the dialog that asks it, and
    // must not take a newer submission's place either.
    if (event.key && askedKeys.has(event.key)) return
    if (askReviewCopy(event)) return
    // The final still reaches the toast; the dialog opens beside it.
    askReviewCopyForPrClone(event)
  }
  forgetFinishedPrClone(event)
  showStatusToast(
    event.key,
    event.tone ?? "info",
    wireProse(event.message ?? "", event.segments),
    event.sticky ?? false,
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
  if (id === undefined || id !== state.selectedSessionId) return
  const rev = event.rev
  // Strictly newer only: an event at the rev already applied reports nothing
  // this pane does not have, and at tens of thousands of files a refetch is
  // megabytes of JSON. A revless event (a cold-cache catch-up) and the error
  // state still always refetch.
  if (
    state.changes.phase === "error" ||
    rev === undefined ||
    rev > state.changes.rev
  ) {
    loadChanges(id)
  }
}

function routeEvent(event: EventsServerMessage): void {
  switch (event.event) {
    case "connected":
      if (typeof event.id === "string") setConnectionId(event.id)
      return
    case "status":
      handleStatusEvent(event)
      return
    case "status_cleared":
      dismissNotification(event.key ?? ANON_TOAST_ID)
      return
    case "config.changed":
      loadBootstrap()
      // A password or a `[server.auth]` change (from the CLI, a hand edit plus
      // reload, or another browser) moves what the banners and Preferences show.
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
  }
}

// While a reopened app socket's dux is not yet known to be this page's, what it
// pushes is held here rather than applied, with the refetch the open owes; the
// identity answer then applies both, or drops both for a different dux.
//
// The hold belongs to the newest open: only that open's check settles it. A
// reopen before it settles keeps what the replaced open held, in order, ahead of
// what the new one brings, so a one-shot frame is never lost on the same run.
// Each open's frames remember the run its own check named: a replaced open's
// frames are applied only when that is the very run the newest open confirms,
// because a document from an older run would outrank the new run's revisions.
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

// Settle what the open `owner` held, on its own check's answer `current`. The
// newest open's settles the hold: `apply` applies the frames of every replaced
// open on the same run, then its own, in the order they arrived, then the held
// refetch; otherwise everything is dropped. A replaced open's check only names
// the run of its own frames, or drops them. A check that belongs to no open
// settles nothing.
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

// Whether what an open held may be applied, on its own check's answer: an
// unknown answer is today's behaviour; a different dux or a new run is not.
function heldMayApply(current: ServerIdentity | null): boolean {
  if (current === null) return true
  if (noteReportedInstance(current.instance) === "different") return false
  return !serverChanged(serverIdentityBaseline, current)
}

function gateCovered(): boolean {
  const kind = getAuthPhase().kind
  return kind === "other_dux" || kind === "not_dux"
}

// `boot()` starts the first bootstrap and spine load alongside
// `eventsSocket.connect()`, so the first `onOpen` consumes this flag rather
// than duplicating that load. Every reconnect open leaves it false and always
// refetches, deliberately not keyed off `state.bootstrap !== null`: a failed
// first fetch leaves that null forever, and the app would never recover.
let skipNextEventsOnOpenLoad = false

// Which run of which build of dux this tab loaded against, read once at boot
// (see `buildApi.ts`). `null` until a read of it lands, and a null baseline
// never forces a reload: unknown is not "changed".
let serverIdentityBaseline: ServerIdentity | null = null

// The gaps before each re-ask of an identity read that answered UNKNOWN. A blip
// on the one endpoint that decides whether this tab is running against the
// server that served it is not a reason to stop asking at once, but a server
// that never answers it is not worth a request every few seconds either.
//
// Without a baseline the asking never stops: it carries on at the last gap,
// because a reconnect compares against the baseline, and a tab that has none
// cannot notice a restart however many times it reconnects. A run check that
// follows a known baseline stops after the last gap (about three minutes in
// all) until the events socket reconnects, which is the moment dux can have
// been restarted underneath the page and so the moment the question matters.
const IDENTITY_REPROBE_BACKOFF_MS = [5000, 10000, 20000, 40000, 60000, 60000]
const IDENTITY_REPROBE_FLOOR_MS = IDENTITY_REPROBE_BACKOFF_MS[IDENTITY_REPROBE_BACKOFF_MS.length - 1]
let identityReprobeTimer: ReturnType<typeof setTimeout> | null = null
let identityReprobesUsed = 0
// Set when the app socket is disposed: the page is torn down and nothing may
// be left scheduled behind it.
let identityReprobesStopped = false

function cancelIdentityReprobe(): void {
  if (identityReprobeTimer === null) return
  clearTimeout(identityReprobeTimer)
  identityReprobeTimer = null
}

// A known answer ends the sequence, and a reconnect starts it over.
function resetIdentityReprobes(): void {
  cancelIdentityReprobe()
  identityReprobesUsed = 0
}

// Ask again, once, after the next gap. Idempotent: several unknown answers in
// flight at once still schedule a single re-ask. The re-ask asks whichever
// question is still open: without a baseline, a run check could never see a
// change, so it is the baseline that is asked for.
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

// The identity re-asks are scheduled for the app socket's sake, so they end
// with it.
eventsSocket.onDispose = () => {
  identityReprobesStopped = true
  cancelIdentityReprobe()
}

// Learn the run-identity baseline the hard reload compares against. A tab that
// never learns one has that protection off for its whole life, so an unknown
// answer is retried rather than accepted.
//
// Completing this read, with an answer or without one, is also what opens the
// PTY retry gate: it is a round trip to the server this tab loaded from, so the
// run cannot have moved unnoticed. A failed read validates too, since holding
// every terminal shut over one unreachable endpoint is the wrong failure.
async function loadServerIdentityBaseline(): Promise<void> {
  let answer: ServerIdentity | null
  try {
    answer = await fetchServerIdentity()
  } catch (e) {
    // Never sent, or refused for the session: nothing was checked. The
    // sign-in that ends this runs the check again (`resumeAfterSignIn`).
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

// Is this the server that served this tab? A reconnect is the only moment dux
// can have been restarted underneath it, so the answer picks between an
// in-place refetch and a hard reload with no prompt.
//
// It runs alongside that refetch rather than gating it: blocking recovery on a
// network round-trip would strand the app whenever the probe hung, and a reload
// discards whatever the early refetch produced.
let identityProbeSeq = 0

async function reloadIfServerChanged(owner: number | null = null): Promise<void> {
  const seq = ++identityProbeSeq
  const epoch = authEpoch()
  let current: ServerIdentity | null
  try {
    current = await fetchServerIdentity()
  } catch (e) {
    // As above: no answer is no check, and the gate stays shut. What a held
    // open was waiting for is today's unchecked recovery.
    settleHeldOpen(owner, !gateCovered())
    if (isAuthInterruption(e)) return
    throw e
  }
  // A newer check was asked since: it decides the page; this one only settles
  // what its own open held.
  if (seq !== identityProbeSeq) {
    settleHeldOpen(owner, !gateCovered() && heldMayApply(current), current)
    return
  }
  // A late answer decides nothing: the page left its session, or it is
  // already covered by the gate.
  if (authEpoch() !== epoch || authPaused()) {
    settleHeldOpen(owner, !gateCovered())
    return
  }
  // A different dux is not a restart of this one: the page is covered and asks,
  // rather than reloading itself into somebody else's dux.
  if (current !== null && noteReportedInstance(current.instance) === "different") {
    settleHeldOpen(owner, false)
    reportOtherDux()
    return
  }
  if (serverChanged(serverIdentityBaseline, current)) {
    // Published BEFORE the reload, because the reload is not instantaneous and
    // the memories keyed to the old run's counters (a pane's ghost connection
    // ids, the applied replay generation) can be read in the meantime. See
    // `serverRun.ts`.
    noteServerRunProbe("changed")
    settleHeldOpen(owner, false)
    reloadLeavingNoModalEntry()
    return
  }
  settleHeldOpen(owner, true, current)
  noteServerRunProbe(current === null ? "unknown" : "same")
  // The check has RESOLVED and the run has not moved, which is the moment a PTY
  // socket may attach again. `conn === "open"` is true a whole round trip before
  // this, and attaching an agent's pty launches its provider, so the gate reads
  // this signal and never that one. See `serverValidated.ts`.
  noteServerValidated()
  // An UNKNOWN answer opens the gate (unknown is not evidence of a change) but it
  // is not evidence of SAMENESS either, so it is never latched. Without the
  // re-ask, one transient failure on a reconnect after a restart left the tab
  // running old code against a new run indefinitely, which is the exact thing
  // this check exists to prevent.
  if (current === null) scheduleIdentityReprobe()
  else if (serverIdentityBaseline !== null) resetIdentityReprobes()
}

// After a (re)connect the socket has re-sent the whole interest set; re-fetch so
// anything missed while disconnected is recovered (an event that arrived during
// the outage is gone otherwise). The `config` coarse topic is always subscribed,
// so refetch the bootstrap document too; a `config.changed` missed during the
// outage would otherwise leave stale providers/macros/UI flags until the next
// config edit. The selected session's changes are also recovered when one is set.
eventsSocket.onOpen = () => {
  const skippedBootLoad = skipNextEventsOnOpenLoad
  if (skipNextEventsOnOpenLoad) {
    // First open after a boot/login load: skip the duplicate fetch this once.
    skipNextEventsOnOpenLoad = false
  } else {
    // Re-fetch both so anything missed during the outage recovers. Concurrent
    // loads are safe: spine and bootstrap loads are both seq-guarded.
    //
    // The deep-linked route is captured before `loadWorkspace` so a transient
    // exit-eject during the reconnect cannot wipe the hash first.
    //
    // The identity probe comes first: dux may have been restarted during the
    // outage, and refetching state into old code is the wrong recovery.
    armReconnectDeepLink()
    // The probe below is this reconnect's own ask, so the backoff of any earlier
    // unknown answer starts over behind it. Its answer cannot fill a missing
    // baseline, so that ask is queued at the first step whatever it says.
    resetIdentityReprobes()
    if (serverIdentityBaseline === null) scheduleIdentityReprobe()
    const recover = () => {
      loadBootstrap()
      loadWorkspace()
      const id = state.selectedSessionId
      if (id === null) return
      setState({ changes: loadingChanges(id) })
      void restartChanges(id)
    }
    if (openedInstance() !== null) {
      // A page that knows its dux applies nothing from this socket until the
      // answer to this open's check says it is that dux.
      const owner = ++openSeq
      if (held === null) held = []
      held.push({ owner, frames: [], run: null })
      heldRecovery = recover
      void reloadIfServerChanged(owner).catch(() => settleHeldOpen(owner, !gateCovered()))
    } else {
      void reloadIfServerChanged()
      recover()
    }
    // The server's ownership epoch counter restarts at zero if the server itself
    // restarted during the outage; clear our per-pty high-water marks so a fresh
    // post-restart `pty.owner` is not wrongly ignored as stale. A reconnect is the
    // only path a restarted server's epochs reach us, and there is no `pty.owner`
    // replay, so this can never drop a still-relevant in-flight handover.
    resetPtyOwnerEpochs()
  }
  // Both branches: the socket that is about to deliver pushed documents may
  // belong to a different run of the server than the last one did, and its
  // revisions start again from 1. Forget what was applied so the first push of
  // this generation lands. (On the boot open this only risks re-applying the
  // document the boot fetch just applied, which is idempotent.)
  resetAppliedWorkspaceRev()
  // The reconnect's own recovery restarts the changes above.
  if (!skippedBootLoad) return
  const id = state.selectedSessionId
  if (id === null) return
  setState({ changes: loadingChanges(id) })
  void restartChanges(id)
}

// Signed back in after the session ended underneath the page. Everything that
// failed while signed out was dropped, so the app refetches as it does after an
// outage. An app socket that stayed open has no `onOpen` coming, so this does
// the refetch itself; one that was closed is reopened by its own sign-in
// subscription, and its `onOpen` refetches. The boot latch is cleared either
// way: a boot whose first loads were refused must not skip the recovery.
function resumeAfterSignIn(): void {
  skipNextEventsOnOpenLoad = false
  // The run check owed since the sign-out (see the `subscribeAuth` below). Run
  // here as well as by a reopening socket's `onOpen`, because a socket that
  // stayed open has no `onOpen` coming. Like a reconnect, it is a fresh ask,
  // so any earlier backoff starts over behind it.
  resetIdentityReprobes()
  if (serverIdentityBaseline === null) void loadServerIdentityBaseline()
  else void reloadIfServerChanged()
  if (state.conn !== "open") return
  armReconnectDeepLink()
  loadBootstrap()
  loadWorkspace()
  const id = state.selectedSessionId
  if (id === null) return
  setState({ changes: loadingChanges(id) })
  void restartChanges(id)
}

// Move the changed-files subscription from one session to another. A null side
// means "no session" (clear/select-nothing). A no-op when unchanged.
function switchChangesSubscription(
  prev: string | null,
  next: string | null,
): void {
  if (prev === next) return
  if (prev !== null) eventsSocket.unsubscribe([changesTopic(prev)])
  if (next !== null) eventsSocket.subscribe([changesTopic(next)])
}

// Fire a changed-files fetch for `sessionId` and route the outcome through the
// guarded apply and error handlers, so a failed fetch never surfaces as an
// unhandled rejection. The returned promise never rejects; it exists for a
// caller that must report on the result, such as the forced refresh.
//
// One fetch per session at a time. A request made while one is in flight for
// the same session does not race it: it books ONE follow-up that starts when
// the current fetch settles, because the fetch in flight may predate whatever
// prompted the request, and any further requests share that follow-up. The
// promise a caller gets settles once the fetch that answers its request has.
//
// Coalescing is for ordinary events only. Anything that puts the slice back
// into loading (a reconnect, Refresh, a forced refresh, a session switch)
// starts a new generation instead: it aborts the fetch in flight and starts its
// own, so a request stuck on a half-open connection can never hold the pane in
// loading behind it. A superseded fetch's late answer, success or failure, is
// dropped by its generation.
interface ChangesFetchEntry {
  sessionId: string
  generation: number
  controller: AbortController
  settled: Promise<void>
  followUp: Promise<void> | null
}
let changesFetch: ChangesFetchEntry | null = null
let changesGeneration = 0
// The fetch that opened the current loading window, and so the only one whose
// failure may turn that window into the error state.
let changesWindowOpener: ChangesFetchEntry | null = null

// Abandon whatever is in flight: the next fetch starts a new generation.
function supersedeChangesFetch(): void {
  changesGeneration += 1
  changesFetch?.controller.abort()
  changesFetch = null
  changesWindowOpener = null
}

// Put the slice into loading for `sessionId` and start the fetch that answers
// for that loading window, superseding any fetch in flight.
function restartChanges(sessionId: string): Promise<void> {
  return loadChanges(sessionId, { opensWindow: true })
}

function loadChanges(
  sessionId: string,
  { opensWindow = false }: { opensWindow?: boolean } = {},
): Promise<void> {
  const current = changesFetch
  if (!opensWindow && current !== null && current.sessionId === sessionId) {
    current.followUp ??= current.settled.then(() =>
      // Nobody needs it any more: the session was switched away from, or a
      // reset started a newer fetch that answers for this request too.
      state.selectedSessionId === sessionId &&
      current.generation === changesGeneration
        ? loadChanges(sessionId)
        : undefined,
    )
    return current.followUp
  }
  if (opensWindow) supersedeChangesFetch()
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

// Apply a fetch response, dropping it when it lost a race. Two guards:
//   1. the requested session must still be selected AND own the slice (a fast
//      session switch already moved on); and
//   2. the response `rev` must be >= the applied `rev` (an older, out-of-order
//      response must not overwrite newer data).
function applyChangesResponse(
  sessionId: string,
  resp: SessionChangesResponse,
): void {
  if (state.selectedSessionId !== sessionId) return
  if (state.changes.sessionId !== sessionId) return
  if (resp.rev < state.changes.rev) return
  const previous = state.changes
  // Everything downstream memoizes by reference, so an answer that repeats
  // what is on screen keeps the arrays and file objects already there, and one
  // that changes nothing at all is not applied: every `setState` re-renders
  // every unselective subscriber in the app.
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
    },
  })
}

// Apply a failed fetch. A 404 means the session is gone; clear the slice (the
// next spine's `pruneSelectionIfGone` clears the selection). Anything else
// (409 git lock, 5xx, network) lands in `error` so the pane shows a Refresh
// affordance; the poller's eventual recovery event self-heals it. Same staleness
// guards as the success path so a late failure can't clobber a newer state.
function applyChangesError(
  sessionId: string,
  err: unknown,
  opensWindow: boolean,
): void {
  if (state.selectedSessionId !== sessionId) return
  if (state.changes.sessionId !== sessionId) return
  if (err instanceof ChangesFetchError && err.status === 404) {
    setState({ changes: emptyChanges() })
    return
  }
  // Only the fetch that opened the current loading window may flip the slice to
  // error. A failure from any other fetch (a follow-up, or one that lost the
  // race to a successful one) must not turn a loading or loaded pane into an
  // error pane. The next `session.changes` event still self-heals an error
  // state regardless.
  if (!opensWindow || state.changes.phase !== "loading") return
  const message =
    err instanceof Error ? err.message : "Could not load changed files."
  setState({
    changes: { ...state.changes, sessionId, phase: "error", error: message },
  })
}

// Re-fetch the selected session's changes; a no-op when nothing is selected.
//
// This only re-reads, and the server answers from its per-session cache, so it
// is right after an error or an event and wrong for a user-driven "refresh
// now", which would hand back the same answer. Use `forceRefreshChanges`.
export function refreshChanges(): void {
  const id = state.selectedSessionId
  if (id === null) return
  setState({ changes: loadingChanges(id) })
  void restartChanges(id)
}

// Force the server to ask git again, then re-read. Rejects when the forcing
// POST fails so the caller can report it, but the re-read runs either way: a
// pane stuck in `loading` after a failed force is worse than a stale one.
//
// No success toast: the whole list re-renders with its own counts, which is the
// big and unmistakable change a confirmation is not owed for.
export async function forceRefreshChanges(): Promise<void> {
  const id = state.selectedSessionId
  if (id === null) return
  setState({ changes: loadingChanges(id) })
  // A fetch already in flight predates the forced refresh and answers nothing
  // the pane is now waiting for.
  supersedeChangesFetch()
  try {
    await git.refreshChanges(id)
  } finally {
    await restartChanges(id)
  }
}

// Coalesces the visibilitychange + focus pair browsers emit together on return.
let revisitRefreshInFlight: string | null = null

function refreshChangesOnRevisit(): void {
  if (!state.booted || state.offline || authPaused()) return
  const id = state.selectedSessionId
  if (id === null || revisitRefreshInFlight === id) return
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

// Monotonic sequence for bootstrap loads, mirroring `loadWorkspaceSeq`. Rapid
// `config.changed` events fire concurrent `fetchBootstrap()`s and nothing else
// orders the replies, so without this a client goes on applying config the
// server has already replaced until an edit happens to come back in order.
let loadBootstrapSeq = 0

// Fetch the bootstrap document and fold it into state. Errors are swallowed: on
// first boot the slice stays `null` (consumers fall back to defaults) and a
// later `config.changed` event or a reconnect retries; on a refetch the last
// good bootstrap is kept rather than blanking the UI. Never surfaces as an
// unhandled rejection.
function loadBootstrap(): void {
  const seq = ++loadBootstrapSeq
  fetchBootstrap()
    .then((b) => {
      // Discard this (now-stale) result once a newer load has started. Same rule
      // as `applyWorkspace`: the newest request wins, whatever order the replies
      // arrive in.
      if (seq < loadBootstrapSeq) return
      applyBootstrap(b)
    })
    .catch((err) => {
      // Keep the previous bootstrap (null on first boot); a config.changed event
      // or reconnect will retry. Warn so a persistently-failing fetch (e.g. a
      // first boot that stays empty) is visible in the console rather than silent.
      console.warn("[dux] bootstrap fetch failed; will retry on reconnect", err)
    })
}

/// The bootstrap as the server holds it now, for a save that compares against
/// it, or null when the server could not be asked.
export function currentBootstrap(): Promise<Bootstrap | null> {
  return refetchBootstrap().catch(() => null)
}

// `loadBootstrap` under the same newest-wins rule, but resolving the document for
// a caller that reseeds from it and letting a failure reach that caller.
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

// Applies fresh config and retires optimistic overrides once the server confirms
// them, leaving config as the shared source of truth.
function applyBootstrap(b: Bootstrap): void {
  // Publish the user's auto-clear window to the one raiser, which reads it on
  // the way past on every notification. Nothing downstream captures it, so
  // nothing downstream can hold a stale copy: a config edit reaches the next
  // notification raised anywhere in the app, including one raised from a mount
  // effect that ran long before the bootstrap document landed.
  setStatusClearSeconds(b.status_clear_seconds)
  // The connection timings and the retry budget, on the same idiom and for the
  // same reason: the socket, cover and heartbeat callbacks that read them are
  // long-lived, so they read through the module rather than closing over a
  // render's copy.
  publishConnectionTiming(b)
  setState({
    bootstrap: b,
    changesPaneOverride: reconcileConfirmedOverride(
      state.changesPaneOverride,
      b.show_changes_pane,
    ),
    // Same reconcile for the accessory-bar override: drop the optimistic
    // override once the refetched config confirms it, so config becomes the
    // single source of truth across every connected client.
    mobileAccessoryBarOverride: reconcileConfirmedOverride(
      state.mobileAccessoryBarOverride,
      b.mobile_accessory_bar ?? true,
    ),
    agentSort: reconcileConfirmedOverride(state.agentSort, b.agent_sort),
  })
  // Reflect the configured instance name and favicon in the browser tab, plus the
  // live attention count/dot. Guarded inside `refreshAttentionChrome` because the
  // store also runs under the Node test environment, where `document` is absent
  // unless a test stubs it. Runs on first load and on every config.changed
  // refetch, so a live rename updates the tab (and re-applies the current dot)
  // without a reload.
  refreshAttentionChrome()
  // The server decided this launch's first-load screen once, at startup, and
  // holds it in memory, so it arrives on the FIRST bootstrap of a client that
  // connects at any point, and on the `config.changed`-driven refetch the server
  // emits the moment the decision resolves (which is how a browser already open
  // during a slow release-notes fetch still gets the screen). Guarded inside.
  offerAutomaticFirstLoad(b.pending_first_load ?? null)
  // The GitHub hosts may have moved under an open clone dialog; a destination
  // the user has not edited follows them, as it follows the address.
  if (state.cloneProject) patchCloneProject({}, false)
}

// Repaint the tab title's `(N) ` prefix and the favicon's attention dot from
// the agents flagged in the current spine. Call it whenever the count, the base
// title or favicon, or the surface bit could have changed;
// `applyAttentionFavicon` composes at most once per state, so it is cheap on
// every spine apply. Self-guards on the DOM.
function refreshAttentionChrome(): void {
  if (typeof document === "undefined") return
  refreshTabTitle()
  applyAttentionFavicon(state.bootstrap?.favicon, attentionCount() > 0)
}

// The flagged agents this surface counts. The server stops flagging agents
// once `ui.attention_indicator` is off, but a live toggle can arrive before the
// spine that drops the flags; the setting wins, so neither the count nor the
// favicon dot outlives it.
function attentionCount(): number {
  return state.bootstrap?.attention_indicator === false
    ? 0
    : attentionCountForSurface(state.spine?.sessions ?? [], state.standaloneEditor)
}

// Write the browser-tab title for where this tab is (see `lib/tabTitle.ts`).
// Runs on every state change, so it writes only when the string moved. The
// last string written is kept rather than read back from `document.title`,
// which the browser hands back with its whitespace collapsed.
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

// Monotonic sequence for spine loads: rapid change events fire concurrent
// `fetchWorkspace()`s, and without this an older reply resolving last would
// overwrite a newer spine. Each `loadWorkspace` captures the seq it bumped to
// and `applyWorkspace` discards a result once a newer load has started.
//
// It orders fetch against fetch and nothing else. Fetch against push is ordered
// by the server's `rev` below, since only the server knows which is later.
let loadWorkspaceSeq = 0

// How many workspace documents have been applied, so an operation can tell
// whether one landed while it was in flight.
let workspaceApplies = 0

// Whether this server pushes the workspace document. Set by the first pushed
// frame this client could actually process, never unset: until then (an older
// server, or a server whose frames dux cannot read) the coarse pings keep
// driving a refetch, which is the whole fallback.
let serverPushesWorkspace = false

// The highest workspace revision applied, or `null` for "none yet". A document
// carrying a revision at or below this one describes a state already applied and
// is discarded, whichever way it arrived.
//
// Revisions are scoped to one run of the server and one socket generation: a
// restart mints them from 1 again, so a client holding the previous run's
// high-water mark would discard every push and freeze the sidebar.
// `eventsSocket.onOpen` therefore clears this. The run-id reload is not the
// guard here: it answers whether the code changed, and it never reloads on an
// unanswered probe.
let appliedWorkspaceRev: number | null = null

// Forget the applied revision. Called on every events-socket open, including
// the first: the boot fetch may already have applied a revision, and re-applying
// the same document is merely redundant, while discarding a fresh one would be
// wrong.
function resetAppliedWorkspaceRev(): void {
  appliedWorkspaceRev = null
}

// Fetch the workspace spine and fold it into state. Errors are swallowed: on
// first boot the slice stays `null` (consumers fall back to empty lists) and a
// later `projects.changed`/`sessions.changed` event or a reconnect retries; on a
// refetch the last good spine is kept rather than blanking the sidebar. Never
// surfaces as an unhandled rejection.
function loadWorkspace(): void {
  const seq = ++loadWorkspaceSeq
  fetchWorkspace().then(
    (s) => {
      // Applying is not fetching: folding a throw from the apply into the
      // rejection handler below would report a good fetch as a failed one. A
      // backstop for the apply as a whole, not the history-write guard, which
      // lives in `syncUrl` because most URL writes are user clicks.
      try {
        applyWorkspace(s, seq)
      } catch (err) {
        console.warn("[dux] spine apply failed", err)
      }
    },
    (err) => {
      // Keep the previous spine (null on first boot); an event or reconnect will
      // retry. Warn so a persistently-failing fetch (e.g. a first boot that stays
      // empty) is visible in the console rather than silent.
      console.warn("[dux] spine fetch failed; will retry on reconnect", err)
    },
  )
}

// Apply a freshly fetched spine, the single place sidebar data lands. Order
// matters: set the slice with reconciled overlays first, then focus (which only
// selects a session present in the spine, so the prune leaves it alone), then
// prune.
//
// `seq` is the `loadWorkspaceSeq` the originating `loadWorkspace` captured; a
// stale result is discarded so a slow reply cannot overwrite a fresher spine or
// re-run focus and prune against outdated data.
function applyWorkspace(rawSpine: Spine, seq: number, pushed = false): void {
  if (seq < loadWorkspaceSeq) return
  // The server's ordering, applied to both delivery paths from one place. A
  // document with no revision at all comes from a server that predates the
  // push; it cannot be ordered, so it is applied and leaves the high-water mark
  // alone rather than pinning it to a guess.
  const rev = rawSpine.rev
  if (rev !== undefined) {
    if (appliedWorkspaceRev !== null && rev <= appliedWorkspaceRev) return
    // The high-water mark is recorded at the END of this function, not here:
    // the reconciliation steps below can throw (the callers' try/catch says
    // so), and a rev recorded before a failed apply would make the fallback
    // refetch of this same document read as stale and be discarded.
  }
  // Only the document being applied moves the clock reading: a stale one was
  // sent earlier and would put an older reading back.
  noteServerClock(rawSpine.clock)
  // `tabs` is normalized to an array at the fetch boundary (`fetchWorkspace`), so an
  // older server that omits the field degrades to an empty strip rather than
  // throwing on the `session.tabs` derefs downstream.
  const spine = rawSpine
  workspaceApplies += 1
  // The outgoing session list, captured before `setState` swaps the spine. A
  // vanished agent picks its replacement from this ordering (see
  // `navigateAfterVanish`), since the new list no longer holds its position.
  const previousSessions = state.spine?.sessions ?? []
  const previousTerminals = state.spine?.terminals ?? []
  const previousTerminalOrder = state.pendingTerminalOrder
  // Retire the "explicitly started" latch for any tab whose launch has been
  // answered, either way: the process is up, or the run is recorded as failed.
  // Dropping it on liveness lets a later exit re-show the card, and dropping it
  // on a recorded failure stops a press from hiding the diagnosis surface
  // forever when the retry fails too. Tabs still waiting keep their latch.
  const answeredTabIds = new Set(
    spine.sessions.flatMap((s) =>
      s.tabs.filter((t) => t.has_live_process || t.last_run_failed).map((t) => t.id),
    ),
  )
  const prunedDormant = state.startedDormantTabs.filter((id) => !answeredTabIds.has(id))
  noteTerminalRows(spine.terminals)
  for (const terminal of spine.terminals) createdTerminalsNotYetListed.delete(terminal.id)
  for (const session of spine.sessions) {
    for (const tab of session.tabs) addedAgentTabsNotYetListed.delete(tab.id)
  }
  const pinMove = keepScreenThroughPinMove(spine)
  const bareOpenedSlot = selectedBareAddressOpensSlot()
  setState({
    ...pinMove,
    spine,
    startedDormantTabs:
      prunedDormant.length === state.startedDormantTabs.length ? state.startedDormantTabs : prunedDormant,
    // A draft outlives a remount on purpose; it must not outlive its TARGET. An
    // agent tab or terminal that has left the spine has no surface to type into
    // and no way back to one, so its unsent text is unreachable rather than
    // preserved.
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
  // Restore a boot-time deep-link before focus/prune: it selects only a session
  // present in this spine (so prune leaves it alone), and it is a one-shot that
  // self-clears, so it never fights a create-focus or a later refetch.
  restoreDeepLink(spine)
  // Retire a not-found screen the moment this spine proves its URL right again.
  // Its position relative to the focus step below is not load-bearing: a
  // freshly created agent wins the focus either way, because `focusNewlyCreatedSession`
  // running second simply overwrites the retry's selection, and running first
  // clears `routeNotFound` (any patch carrying a target does, see `setState`),
  // which makes the retry return immediately. Reading in URL-then-create order.
  retryRouteNotFound(spine)
  focusNewlyCreatedSession(spine)
  // The open editor's own ending runs FIRST, before the prunes: on the
  // standalone tab the selection prune would clear the surface flag along
  // with the selection and the tab would go blank before anything had said
  // why, and on either surface the editor prune would silently delete the
  // tabs a dirty hold exists to protect.
  if (!endOpenEditorIfRootGone(spine)) {
    pruneSelectionIfGone(spine, previousSessions, previousTerminals, previousTerminalOrder)
    pruneEditorStateIfGone(spine)
  }
  // Re-restore a reconnect deep-link once its agent is present and back to
  // `active`, undoing a transient exit-eject that fired during the reconnect.
  restoreReconnectDeepLink(spine)
  // The address names the first tab by the agent alone only while the bare
  // address opens it, so a pin move or a new remembered tab respells it.
  if (pinMove !== null || selectedBareAddressOpensSlot() !== bareOpenedSlot) syncUrl("replace")
  // The flagged-agent count may have changed with this spine: refresh the
  // browser-tab count prefix and the favicon dot. Backgrounded tabs update too,
  // since spines arrive from server pushes without a visit.
  refreshAttentionChrome()
  // Only now that every step above survived does this revision count as
  // applied; see the comment at the staleness check.
  if (rev !== undefined) appliedWorkspaceRev = rev
}

// What keeps the screen as it was when the selected agent's pin moves to
// another of its tabs and the tab that held it stays (a close hands the pin on
// with the closed tab gone, and its own landing decides what shows). A stopped
// tab on screen taking the pin keeps its Start session card, since a mounted
// pane would start it, and the tab above the dock stays the one shown. `null` when the pin
// did not move that way.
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

// Drop editor-tab state for any root whose target has left the spine, and close
// the editor if it pointed at that target. The editor's own out-of-band clear,
// mirroring `pruneSelectionIfGone` for the main selection.
//
// A terminal root is checked against the live terminals: an editor must not
// outlive its target, and a terminal id is never reused, so there is nothing to
// come back for.
function pruneEditorStateIfGone(spine: Spine): void {
  const live = liveEditorRootKeys(spine)
  pruneDeadEditorTabs(live, null)
  const openRoot = state.editorTarget?.root ?? state.editorRoute?.root ?? null
  if (openRoot !== null && !live.has(rootKey(openRoot))) {
    // State only, NO URL write: `pruneSelectionIfGone` (which runs before
    // this in the same `applyWorkspace` pass) is the single URL writer for a
    // vanished session. Its navigation already serializes without the
    // editor suffix, because `currentRoute` drops an editor arm whose
    // session no longer matches the focused target. A second writer here
    // (calling `closeEditor()` here) would push or double-write.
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

// Drop the tabs (and their drafts) of every root the spine no longer has,
// except the one a dirty vanish-hold is protecting, when there is one. The
// hold shields exactly the root whose unsaved text is still on screen; a
// different dead root has nothing on screen and no question pending, so its
// tabs are pruned in the same pass rather than surviving behind the hold and
// keeping the beforeunload guard armed for text nobody can see.
function pruneDeadEditorTabs(live: Set<string>, heldKey: string | null): void {
  for (const key of Object.keys(state.editorTabs)) {
    if (key === heldKey) continue
    if (!live.has(key)) clearEditorTabsForKey(key)
  }
}

// Drop the global agent-order overlay once the server's session order (spine is
// already in global sort_order) shows what we optimistically applied, judged
// over the sessions both still name, so an agent created or deleted before the
// confirming spine cannot pin the overlay.
function reconcilePendingAgentOrder(
  spine: Spine,
  pending: string[] | null,
): string[] | null {
  if (!pending) return null
  const serverIds = spine.sessions.map((s) => s.id)
  return overlayShown(serverIds, pending) ? null : pending
}

// Mirror of `reconcilePendingAgentOrder` for the terminals' global order. The
// spine carries EVERY terminal (any owner) in one flat collection, and the
// authoritative flat order is that collection sorted by the global `sort_order`
// (which a reorder restamps to the dragged order). The overlay clears once that
// server order shows what we optimistically applied, over the terminals both
// still name. The server puts a terminal row's tabs together wherever any of
// them comes first, so the overlay is compared with each row gathered that way.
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

// `order` with each terminal row's tabs gathered at the place of the first of
// them, in the row's order as `terminals` gives it.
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

// Drop each list-place overlay once the spine shows the terminal there, or the
// terminal is gone. Kept as the same object when nothing changed, so an
// unrelated spine does not re-render the list.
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

// Drop each terminal row's drag overlay once the spine shows it, the row is
// gone, or the request was answered and this document was made after that
// answer, by the rule an agent's tab strip follows (`madeAfterAnswer`).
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

// Whether a document was made after a reorder's answer, so whatever order it
// shows is newer than the one dragged. A fetch is newer when it started after
// the answer; a pushed document when its revision reaches the one the answer
// named, since a push made before the reorder can still arrive after the
// answer.
function madeAfterAnswer(
  answered: { seq: number; minRev: number | null },
  doc: { seq: number; pushed: boolean; rev: number | undefined },
): boolean {
  return doc.pushed
    ? doc.rev !== undefined && answered.minRev !== null && doc.rev >= answered.minRev
    : doc.seq > answered.seq
}

// Drop each tab-strip overlay once it has done its job: the spine's strip shows
// it, the agent is gone, or the request was answered and this document was made
// after that answer (whatever order it shows: another screen's reorder in
// between must not stay hidden behind ours until a reload). A fetch is newer
// when it started after the answer; a pushed document when its revision reaches
// the one the answer named, since a push made before the reorder can still
// arrive after the answer.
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

// Drop a promoted-slot overlay once the spine has caught up with the close it
// covers, or the session is gone. The overlay only covers the window between
// the close's answer and the spine confirming it.
//
// "Caught up" is the closed tab having left the tab list, not the spine naming
// the promoted tab as the slot: another surface promoting again first would
// make that wait forever, while the close's own disappearance is a fact any
// later spine carries.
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

// The slot tab id for an agent this client is acting on. A promotion this
// client just performed wins over the spine, which has not caught up with it
// yet; otherwise resolved from the live spine when the agent is in it, and from
// the id-only rule when it is not (an action fired against a session the spine
// has not caught up with yet).
function slotTabIdFor(sessionId: string): string {
  const session = state.spine?.sessions.find((s) => s.id === sessionId)
  return (
    slotTabIdOf(sessionId, session, state.pendingSlotTab) ??
    slotTabTargetId(sessionId)
  )
}

// Slot-ness when this module holds two ids rather than a session record.
//
// The placeholder spelling counts too: a target built before any spine arrived
// names the slot tab by the session id, which is the URL grammar's way of
// saying "the first tab, whichever it is". Both spellings must answer alike, or
// one position serializes to two hashes. A real tab cannot collide, since a
// session's own id is never handed out as a tab id.
function isSlotTabOf(sessionId: string, tabId: string): boolean {
  return tabId === slotTabIdFor(sessionId) || isSlotTabTarget(sessionId, tabId)
}

// Move the user to a real destination when what they were looking at no longer
// exists in the latest spine. Agents persist after exiting (their session stays,
// marked detached), so they only vanish on deletion; terminals are removed
// outright when their PTY exits. `previous` is the session list from the spine
// before this one, which is what gives the gone agent a position to pick a
// neighbour from.
function pruneSelectionIfGone(
  spine: Spine,
  previous: SessionView[],
  previousTerminals: readonly TerminalView[],
  previousTerminalOrder: string[] | null,
): void {
  const target = state.selectedTarget
  if (!target) return
  if (target.kind === "agent") {
    const session = spine.sessions.find((s) => s.id === target.sessionId)
    // The session must still exist; if an extra tab is focused, it must still be
    // in that session's tab list (an extra tab can be closed by ANOTHER client,
    // whose local retarget-to-session-slot never ran here; this is the shared-workspace
    // heal path). A gone extra tab falls back to the session-slot tab rather than
    // ejecting the user to the welcome screen.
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
      // A rewrite, like every other vanish path: the user did not ask to leave
      // the tab, so pushing would leave the dead tab's entry underneath. The
      // `changes` flag is carried across because changed files are
      // session-scoped, so the screen being read survives the tab going away.
      //
      // The landing is the neighbour the strip showed before the tab went, like
      // a browser tab, whoever closed it. A neighbour that is gone too, or a
      // tab this client never saw, falls back to the slot tab.
      const neighbour = tabAfterClose(
        previous.find((s) => s.id === target.sessionId)?.tabs ?? [],
        target.tabId,
      )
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
  // A terminal must still exist under its owner. `ownerHasTerminal` checks both
  // halves at once, the id being present and its owner tag matching the address
  // in hand, so nothing here knows how each owner kind nests.
  const owner = target.owner
  const stillExists = ownerHasTerminal(spine.terminals, owner, target.terminalId)
  if (!stillExists && createdTerminalsNotYetListed.has(target.terminalId)) {
    checkCreatedTerminalStillRuns(target.terminalId)
    return
  }
  const dockSession = owner.kind === "session" ? owner.sessionId : null
  if (stillExists && dockSession !== null) {
    followStackTabAfterClose(spine, previous, dockSession)
    return
  }
  if (!stillExists && dockSession !== null && spine.sessions.some((s) => s.id === dockSession)) {
    // Like a browser tab: the terminal on screen ending shows its neighbour in
    // the dock, the one to its right or else the one to its left, and with
    // none left the agent alone.
    const neighbour = dockNeighbour(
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
    : terminalRowNeighbour(previousTerminals, spine.terminals, target.terminalId)
  if (rowNeighbour !== null) {
    // Like a browser tab: a tab of a terminal row ending shows the tab beside
    // it in the row, the one to its right or else the one to its left.
    fallBackTo(() => selectTerminal(rowNeighbour, owner, { urlMode: "replace" }))
    return
  }
  if (!stillExists) {
    // A terminal that exited has no "next terminal" worth guessing at, so the
    // destination is one level up: the owning agent, or home when there is
    // none. A fallback: it rewrites the current entry, or goes back to the
    // entry behind when that entry is the destination.
    //
    // The lossy `ownerSessionId` suffices because "is there an agent above this
    // terminal" is the whole decision.
    const ownerSession = ownerSessionId(owner)
    const fallback =
      ownerSession !== null && spine.sessions.some((s) => s.id === ownerSession)
        ? ownerSession
        : null
    fallBackTo(() => selectSessionRoute(fallback, "replace"))
  }
}

// The tab on top of the dock closed, here or on another device, while typing
// goes to the dock. Like a browser tab, the tab beside it takes its place, and
// the address, which names the tab on top, is rewritten to say so.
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

// The terminal in front of the dock ended while typing goes to the agent. The
// dock shows its neighbour, like a browser tab. The address names the agent,
// not the dock, so nothing is written.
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

// The destination when the focused agent vanishes under the user: the hub on a
// phone, and on a computer the next active agent in the order already on screen
// (`nextActiveSessionId`), or home when every remaining agent is dormant. A
// fallback (`fallBackTo`): the entry is rewritten rather than pushed, or, when
// the entry behind is already the destination, the app goes back to it so the
// next Back still moves.
function navigateAfterVanish(
  spine: Spine,
  previous: SessionView[],
  goneSessionId: string,
): void {
  // On a phone the destination is the hub, not the next row: the agents list is
  // a screen of its own there, so a neighbouring agent would fill the display
  // identically and read as a delete that hit the wrong one. On a computer the
  // list stays visible beside the pane, so the next row is truthful.
  //
  // A rewrite either way: the entry pushed on the way in names an agent that no
  // longer exists, so pushing over it leaves Back on a not-found screen.
  if (isMobileViewport()) {
    fallBackTo(() => selectSessionRoute(null, "replace"))
    return
  }
  // The overlay first, exactly as `FlatAgentList` does before it partitions and
  // sorts: while a drag is applied but not yet confirmed by the server, the
  // order on screen is the overlay's, so a destination computed from the raw
  // spine would name a row that is not the one below the agent that vanished.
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

// How long an armed create-focus token stays live. Above the longest
// server-side create window (`FROM_PR_CREATE_AWAIT_TIMEOUT`, 60s) so a slow
// create still auto-focuses, but bounded so a create that never lands cannot
// keep a stale token armed to grab a later, unrelated session.
const CREATE_FOCUS_TTL_MS = 90_000

// Whether an armed token has outlived its window. A clone's token has none
// while its operation runs: the record ends it, and it can only ever select the
// agent the record names, so a long wait cannot mis-focus anything. Once the
// record has an outcome, the agent it named gets the usual window to show up.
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

// Snapshot the session ids that exist now and arm auto-focus for an agent this
// client is creating. Call it immediately before dispatching the create.
// Re-arming supersedes any earlier create whose agent never arrived. The scope
// must be the one the new agent lands in: a caller that cannot resolve its
// project skips arming rather than passing a placeholder.
function armCreateFocus(scope: CreateFocusScope): void {
  const knownIds = (state.spine?.sessions ?? []).map((s) => s.id)
  setState({
    pendingCreateFocus: { knownIds, scope, armedAt: Date.now() },
    // Every way to create an agent arms this token, and the new agent is where
    // the user is going, so the Projects list must not be left covering it
    // (it may have been opened from there several dialogs deep, through
    // Worktrees… for instance).
    projectsDialogOpen: false,
  })
}

// Whether a session is the one an armed token is waiting for, by where it
// lives. Exhaustive on the scope so a third way to create an agent has to say
// how it is recognized rather than falling into someone else's arm.
function sessionInCreateScope(
  session: SessionView,
  scope: CreateFocusScope,
): boolean {
  const projectId = workspaceProjectId(session.workspace)
  switch (scope.kind) {
    case "project":
      return projectId === scope.projectId
    // A standalone agent belongs to no project, and that is the whole test: the
    // folder cannot be compared, because the server canonicalizes the path it
    // was handed and may answer with a different string than the one typed.
    case "standalone":
      return projectId === null
    // Whatever the clone's record named. It names the new project too, which
    // is harmless here: only sessions are looked for.
    case "clone":
      return scope.created.includes(session.id)
    default:
      return assertNever(scope)
  }
}

// Focus the agent this client just created, the instant it shows up: with a
// token armed by `armCreateFocus`, the incoming spine is scanned for a session
// unknown at submit time that matches the armed scope. A cheap no-op when
// nothing is pending, and other clients armed nothing, so focus moves only on
// the client that initiated the create.
function focusNewlyCreatedSession(spine: Spine): void {
  const pending = state.pendingCreateFocus
  if (!pending) return
  // Expire a stale token rather than letting it focus an unrelated session that
  // appears long after the create it was armed for (a silently-failed create, or
  // one that never completed). Disarm and bail.
  if (createFocusExpired(pending, Date.now())) {
    setState({ pendingCreateFocus: null })
    return
  }
  const known = new Set(pending.knownIds)
  const scope = pending.scope
  // The record names the clone's agent exactly, so it may already have been on
  // screen when the token learned its id.
  const created = spine.sessions.find(
    (s) => (scope.kind === "clone" || !known.has(s.id)) && sessionInCreateScope(s, scope),
  )
  if (!created) {
    if (scope.kind === "clone") askCloneRecordAboutNewAgents(spine, pending.knownIds, scope)
    return
  }
  // Consume the token before selecting so a later spine can't re-fire.
  setState({ pendingCreateFocus: null })
  // Force the owning project open so the new agent is actually visible: a
  // project the user had collapsed would otherwise hide the row we just
  // selected.
  // A standalone agent has no project group to open; it is a top-level row.
  const createdProjectId = workspaceProjectId(created.workspace)
  if (createdProjectId) setProjectOpen(createdProjectId, true)
  // No latch is needed for the tab the create just started: a brand-new agent's
  // first tab has no recorded failure behind it, so selecting it shows the pane
  // and not the card, whether or not the PTY is up yet.
  selectSession(created.id)
}

// How long one read of a clone's record may wait for its outcome (the server's
// own cap), and the pause before the next read, so a server answering at once
// (handing its engine over, or failing) is not asked again in a tight loop.
const CLONE_RECORD_WAIT_SECONDS = 25
const CLONE_RECORD_PAUSE_MS = 2_000

type CloneScope = Extract<CreateFocusScope, { kind: "clone" }>

// The clone token armed by submit `request`, while it is still the armed one.
function cloneFocusFor(request: number): CloneScope | null {
  const scope = state.pendingCreateFocus?.scope
  return scope?.kind === "clone" && scope.request === request ? scope : null
}

// Fold what the clone's record says into its token, then look for the agent it
// names. An outcome that named no agent the workspace shows ends the token
// unless it succeeded, when the agent gets the usual window to arrive.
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

// Follow a clone's record until it has an outcome or the token is no longer
// this submit's. A record the server does not know (past its retention, or a
// server that restarted) can name nothing, so the token goes; any other failure
// is tried again, since the record outlives a dropped connection.
async function followCloneRecord(request: number, opId: string): Promise<void> {
  while (cloneFocusFor(request) && !cloneFocusFor(request)?.finished) {
    try {
      const view = await projectsApi.operation(opId, CLONE_RECORD_WAIT_SECONDS)
      applyCloneRecord(request, view)
    } catch (e) {
      if (e instanceof ProjectsApiError && e.status === 404) {
        if (cloneFocusFor(request)) setState({ pendingCreateFocus: null })
        return
      }
    }
    if (cloneFocusFor(request)?.finished !== false) return
    await pause(CLONE_RECORD_PAUSE_MS)
  }
}

// A long read of the record answers only at the outcome, which for a clone is
// the agent's provider coming up. So when the workspace shows an agent the
// token has not seen, ask the record at once whether it is the one, and only
// once per such agent.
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
    .catch(() => {})
}

// Record an explicit expand/collapse choice for a project. The sidebar reads
// `projectOpen[id]`, falling back to the default (open when it has agents) when
// absent.
export function setProjectOpen(projectId: string, open: boolean): void {
  if (state.projectOpen[projectId] === open) return
  setState({ projectOpen: { ...state.projectOpen, [projectId]: open } })
}

eventsSocket.onPlan = (plan) => {
  setState({ reconnectPlan: plan })
  // The terminals follow the app socket: while it has stopped trying, their own
  // retry gate holds them shut. Written from the plan rather than from the
  // connection state, because "closed" and "stopped trying" are different
  // things and only one of them means nothing is coming.
  setAppSocketGivenUp(plan.phase === "given_up")
}

eventsSocket.onConn = (conn) => {
  // A connection break invalidates any in-flight optimistic reorder: the
  // command or its rejection may have been lost, and nothing would reconcile
  // the overlay afterwards. It also voids a pending create-focus, whose
  // `knownIds` snapshot predates the disconnect and could mis-identify an
  // unrelated session as ours (a clone's excepted, see
  // `clearPendingClientIntent`).
  const patch =
    conn === "closed" || conn === "failed" ? clearPendingClientIntent() : {}
  // Latch the sticky offline flag that drives the full-screen `OfflineOverlay`.
  // `open` is the only state that clears it; `closed`/`failed` set it; an
  // intermediate `connecting` (a reconnect attempt between drops, OR the very
  // first boot connect) leaves the prior value so the modal neither flickers off
  // mid-retry nor flashes on at boot before we have ever connected.
  const offline =
    conn === "open"
      ? false
      : conn === "closed" || conn === "failed"
        ? true
        : state.offline
  setState({ conn, offline, ...patch })
  // Clear the per-connection id on a drop. It belongs to the now-dead socket; a
  // REST action fired during the reconnect window must NOT stamp it as
  // `X-Connection-Id`, or the server would scope that action's status toasts to a
  // connection that no longer exists and the user would never see them. A null id
  // falls back to scope `All` (broadcast), visible to this client once it
  // reconnects, the safe default. The next `connected` frame re-issues a fresh id.
  if (conn === "closed" || conn === "failed") setConnectionId(null)
  // Every drop owes a fresh run-identity check before any PTY socket attaches
  // again: what was confirmed was confirmed about a connection that is gone, and
  // the server may have been replaced in the gap. The next `onOpen`'s probe
  // re-publishes it.
  if (conn === "closed" || conn === "failed") clearServerValidated()
  // A server refuses the upgrade of a signed-out socket before it can send a
  // close code, and the browser reports that as an ordinary failure. So a drop
  // asks the status route whether the session is still there.
  if (conn === "closed" || conn === "failed") void probeAfterDrop()
  // The per-session changed-files subscription re-establishes on reconnect in
  // `eventsSocket.onOpen` (which also refetches); nothing to re-arm here.
}

// Every action is a REST verb whose failure rejects its promise (the caller
// toasts it and rolls back optimistic state); keyed busy/success/clear arrives
// as `status`/`status_cleared` events over `/ws/events` (see
// `eventsSocket.onEvent`).

// Reset the optimistic agent- and terminal-order overlays. Returned as a patch
// so callers can fold it into a single `setState`. Used on every error path so
// a rejected reorder snaps the UI back to the server's authoritative order.
function clearPendingOrders(): Partial<DuxState> {
  return {
    pendingAgentOrder: null,
    pendingTerminalOrder: null,
    pendingTerminalPlacement: {},
    pendingRowTabOrder: {},
    pendingTabOrder: {},
  }
}

// Clear every transient client intent at once, for the failure and teardown
// paths where an in-flight create can no longer be trusted to resolve: a
// surviving create-focus token would mis-identify a later session as ours, and
// a surviving pane override would strand the pane until reload. Deliberately
// not folded into `clearPendingOrders`, which must not cancel an in-flight
// create-focus.
function clearPendingClientIntent(): Partial<DuxState> {
  return {
    ...clearPendingOrders(),
    // Except a clone's, which mis-identifies nothing: it selects only what its
    // operation's record names, and ends on that record's outcome.
    pendingCreateFocus:
      state.pendingCreateFocus?.scope.kind === "clone" ? state.pendingCreateFocus : null,
    changesPaneOverride: null,
    mobileAccessoryBarOverride: null,
  }
}

// Stable sonner id for the anonymous (no-key) status slot. Sonner otherwise
// assigns a random id on each call, making anonymous clears a no-op and every
// anonymous update a new transient toast instead of an in-place update.
const ANON_TOAST_ID = "dux-anon-status"

// Route a keyed (or anonymous) engine status to a notification. The key acts as
// the notification id so updates re-render in place (busy → success swaps the
// spinner without a new toast) and clears can dismiss by id.
//
// `lib/notify.ts` owns everything else: the severity-graded window, the busy
// leak guard, the `0` opt-out, and `sticky`. A status arrives sticky when the
// engine says so, and an absent flag means not sticky.
function showStatusToast(
  key: string | null | undefined,
  tone: string,
  message: Notice,
  sticky: boolean,
): void {
  const id = key ?? ANON_TOAST_ID // no key → stable anonymous-slot id
  notifyStatus(tone, message, { id, sticky })
}

// Boot: connect the events socket and fetch the initial workspace data. Runs
// once the sign-in gate opens (`authGate.ts`): straight away for a signed-in
// browser or a server with no password in the way, after the login otherwise.
// Setting booted synchronously lets tests use it as a settled signal.
function boot(): void {
  setState({ booted: true })
  // This driver owns the initial load, so the first onOpen must not duplicate it
  // (every later reconnect still retries -- see the flag's docs).
  skipNextEventsOnOpenLoad = true
  eventsSocket.connect()
  loadBootstrap()
  loadWorkspace()
  // Remember which server served this tab, so a later reconnect can tell whether
  // it is still talking to it. Completing this read is also what opens the PTY
  // retry gate for this page; see the function's own doc for why boot has to be
  // the one to do it.
  void loadServerIdentityBaseline()
}
// Off-browser (a build-time static render) there is no server to talk to and no
// socket to open, so the store simply stays at its initial state until whoever
// is rendering seeds it. In a browser and under jsdom the sign-in gate decides
// when: every move into signed-in boots the app the first time and refetches
// after that. The URL is never touched on the way, so the position the page was
// loaded at (or was on when the session ended) is the one it lands on.
// A page that is signed out has checked nothing about the server since, so
// the terminals' attach gate shuts until a real check answers after the next
// sign-in: a server that restarted meanwhile must be noticed before any PTY
// socket attaches (attaching launches a provider).
subscribeAuth(() => {
  if (authPaused()) clearServerValidated()
  // A different dux at this address: the app socket stops talking to it, so
  // the tab neither listens to it nor counts among its browsers.
  if (getAuthPhase().kind === "other_dux") eventsSocket.close()
})

if (hasBrowser) {
  onAuthOpen(() => {
    if (state.booted) resumeAfterSignIn()
    else boot()
  })
  void initAuthGate()
}

// Browser/hardware Back and Forward. Registered ONCE at module scope (never in a
// React effect) so it survives re-renders and shell switches. The browser has
// already moved its own cursor by the time this fires, so the only job here is
// to read the URL it landed on and make the app match it. Nothing is derived
// from `event.state`, and nothing is counted: the hash alone says where we are.
// A traversal while a fallback's own is pending lands that one instead
// (`landTraversal`).
if (hasBrowser) {
  window.addEventListener("popstate", () => {
    onTraversal()
  })
  // Fragment navigation the page itself initiates (`openStandaloneEditorInThisTab`
  // assigning the hash, or a plain in-page hash anchor) is delivered
  // as `hashchange`, and whether a `popstate` accompanies it varies by
  // environment (jsdom fires only `hashchange`; browsers fire both). Listen
  // to both: `applyUrlRoute` is idempotent and by contract never writes the
  // URL back, so a double delivery settles on the same state.
  window.addEventListener("hashchange", () => {
    onTraversal()
  })
  // An open dialog, sheet or menu gets a history entry of its own (see "Modal
  // entries").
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
  // The third argument is the SERVER snapshot, which React demands whenever a
  // component is rendered outside a browser (`renderToString`). The state lives
  // in a module-level variable rather than in the DOM, so the server reads the
  // same one the client does and `getSnapshot` serves both. In a browser React
  // never calls it.
  return useSyncExternalStore(subscribe, getSnapshot, getSnapshot)
}

// The selective form of `useDux`: the component re-renders only when what
// `select` returns changes by reference, not on every `setState` anywhere in
// the app. `select` must return something the store already holds (a slice, a
// field, an element of an array), never a freshly built object or array, or
// every read looks like a change and React loops. For a pane whose render cost
// grows with its data (the Changes pane at tens of thousands of files) this is
// the difference between rendering when its data moves and rendering on every
// keystroke, tick and toast.
export function useDuxSelector<T>(select: (state: DuxState) => T): T {
  const read = () => select(state)
  return useSyncExternalStore(subscribe, read, read)
}

// --- Routing (a tiny hash router) -----------------------------------------
//
// `location.hash` is the source of truth for the whole position, the mobile
// screen included. A hash naming an absent session or a closed terminal
// resolves to `routeNotFound`, never home and never another part of the agent.
//
// A screen change pushes, in both directions; a move within one screen
// replaces. The only screen changes that replace are a restore, a correction
// and a fallback. The app never steps history relatively (it never calls
// `history.go` or `history.back`). Its one traversal is a fallback whose
// destination is the entry right behind, when this page wrote that entry: it
// goes to that exact entry by its Navigation API key rather than writing a
// duplicate over the current one (`traverseOnto`).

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

// What an agent's address names: the provider tab on top of its stack and the
// terminal in front of its dock, when it has one. The part typing goes to rides
// no address.
export interface AgentAddress {
  tabId: string
  terminalId: string | null
}

// A parsed position: the part the address puts first (the named terminal when
// there is one, else the tab), plus, for an agent, everything its address names.
function parseAddress(
  hash: string,
): { target: SelectedTarget; stack?: AgentAddress } | null {
  // A project terminal has its own grammar, because the agent shapes embed a
  // session id and it has none.
  const project = hash.match(/^#\/project\/([^/]+)\/terminal\/([^/]+)$/)
  if (project) return withoutStack(projectTerminalTarget(project))
  // A standalone terminal deep-links with no owner segment, because it has no
  // owner. It cannot be confused with the two nested shapes, which both begin
  // `#/agent/` or `#/project/`.
  const standalone = hash.match(/^#\/terminal\/([^/]+)$/)
  if (standalone) return withoutStack(standaloneTerminalTarget(standalone))
  // The bare agent (its session-slot tab), with an extra tab, a terminal of its
  // dock, or both, each after its literal keyword so a tab named "tab" or
  // "terminal" cannot be confused. The tab comes first when both are named.
  const agent = hash.match(/^#\/agent\/([^/]+)(?:\/tab\/([^/]+))?(?:\/terminal\/([^/]+))?$/)
  return agent ? agentAddress(agent) : null
}

function withoutStack(target: SelectedTarget | null): { target: SelectedTarget } | null {
  return target === null ? null : { target }
}

// One decoded path segment, or null when it is empty or its encoding is
// malformed. `decodeURIComponent` throws a URIError on `%ZZ`, and parsing runs
// at module init, where an unguarded throw would blank the whole app.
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

// The stack is carried only when it says more than the target does: a terminal
// named under an extra tab. Every other address is its target alone.
function agentAddress(
  m: RegExpMatchArray,
): { target: SelectedTarget; stack?: AgentAddress } | null {
  const sessionId = decodeSegment(m[1])
  if (!sessionId) return null
  // A self-aliased `#/agent/<sid>/tab/<sid>` is the session-slot tab written
  // the long way; the writer normalizes it back to the canonical bare form on
  // the way out, so there is only ever one representation of it.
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

// The hash for a target (or the bare path when nothing is selected); an agent's
// tab is spelled by `agentAddressHash`.
function selectionHash(target: SelectedTarget | null): string {
  if (!target) return ""
  if (target.kind === "terminal") {
    // The URL SHAPE is an owner decision, so it is a switch, not a conditional:
    // each owner kind has its own grammar and a new one needs its own, which is
    // a thing to write rather than a thing to fall through into.
    const owner = target.owner
    const tid = encodeURIComponent(target.terminalId)
    switch (owner.kind) {
      case "project":
        return `#/project/${encodeURIComponent(owner.projectId)}/terminal/${tid}`
      case "session":
        return `#/agent/${encodeURIComponent(owner.sessionId)}/terminal/${tid}`
      // No owner segment, because there is no owner. The terminal id alone
      // names it, which is the whole grammar.
      case "standalone":
        return `#/terminal/${tid}`
      default:
        return assertNever(owner)
    }
  }
  return agentAddressHash(target.sessionId, { tabId: target.tabId, terminalId: null })
}

// Whether the selected agent's bare address opens its first tab, which
// decides how `agentAddressHash` spells that tab; `null` with no such agent.
function selectedBareAddressOpensSlot(): boolean | null {
  const session = state.spine?.sessions.find((s) => s.id === state.selectedSessionId)
  return session ? isFirstTab(session, resolveFocusedTab(session)) : null
}

// The hash an agent's address is written as: any other tab adds its `/tab/`
// segment and a terminal in the dock its `/terminal/` one, tab first.
function agentAddressHash(sessionId: string, stack: AgentAddress): string {
  const base = `#/agent/${encodeURIComponent(sessionId)}`
  // The bare address opens the remembered tab, so the slot tab is named by
  // its id while another tab is remembered.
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

// The hash of a route's position without its suffixes: an agent's whole
// address when the route carries one, else the target's own.
function targetHash(route: Route): string {
  const target = route.target
  if (route.stack && target !== null) {
    const sessionId = target.kind === "agent" ? target.sessionId : ownerSessionId(target.owner)
    if (sessionId !== null) return agentAddressHash(sessionId, route.stack)
  }
  return selectionHash(target)
}

// A position in the app: what is focused, whether the changes screen is open
// on top of it, and whether (and where) the editor is open on top of it. This
// is everything the URL encodes and everything the screen is derived from.
// Exported for the route-grammar round-trip tests only.
export interface Route {
  target: SelectedTarget | null
  changes: boolean
  // The editor suffix: the active tab's mode and path, path null when the
  // editor is open with no file. Mutually exclusive with `changes` in the
  // SERIALIZED form: `routeHash` emits at most one suffix (editor wins), and
  // `parseRoute` tries the editor suffix first. `view` rides the query tail
  // and is canonical (see `canonicalEditorView`): absent when it says nothing.
  editor: { mode: EditorViewMode; path: string | null; view?: EditorViewState } | null
  // Theater mode: the focused pane with dux's chrome taken away. A MODIFIER on
  // the position rather than a shape of its own, so it is spelled as a trailing
  // `?view=theater` on whatever grammar the position already has (see
  // `lib/theater.ts`), and it is dropped for every address with no pane to
  // fill: home, the changes screen, and both editor surfaces.
  theater: boolean
  // True when the address is the STANDALONE editor's whole-tab form
  // (`#/editor/agent/<sid>[/<mode>/<encoded-path>]`) rather than the in-app
  // suffix. Only meaningful with a non-null `editor`; it decides which shell
  // `App()` renders and which grammar `routeHash` writes back.
  standalone: boolean
  // For an agent, or a terminal of its dock: the tab and the terminal its
  // address names. Absent, the target alone is written, as it always was.
  stack?: AgentAddress | null
}

// The changes screen rides as a suffix on the focused target's hash, so it
// bookmarks and shares like any other position.
const CHANGES_SUFFIX = "/changes"

// The editor rides as a suffix too: `#/agent/<sid>/editor` (open, no file) or
// `#/agent/<sid>/editor/<mode>/<encoded-path>` (mode = file | diff, path
// encodeURIComponent-encoded, so it is one slashless segment).
const EDITOR_SUFFIX = "/editor"

// Parse the editor suffix off a hash, or null when it carries none. The prefix
// must itself parse as a target of any kind, a terminal included.
//
// Not one greedy regex, deliberately: a file named "editor" puts "/editor" in
// the hash twice, and splitting at the last one leaves a prefix that is not a
// target. Every occurrence is tried, rightmost first, and the first candidate
// whose prefix parses wins.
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

// The standalone editor's whole-tab address: the root's own spelling plus the
// same optional mode/path pair as the in-app suffix. Three shapes, one per
// root the surface can carry:
//
//   #/editor/agent/<sid>
//   #/editor/terminal/<tid>
//   #/editor/project/<pid>/terminal/<tid>
//
// None can collide with the target grammars, which never begin `#/editor/`. An
// agent address always names the session-slot target: the standalone surface is
// the editor, not a tab strip.
function parseStandaloneEditorRoute(hash: string): Route | null {
  const m = hash.match(
    /^#\/editor\/(agent\/[^/]+|terminal\/[^/]+|project\/[^/]+\/terminal\/[^/]+)(?:\/(file|diff)\/([^/]+))?$/,
  )
  if (!m) return null
  try {
    // The root half is the ordinary selection grammar with the `#/editor`
    // prefix peeled off, so the two can never drift: one parser, one spelling.
    const target = parseSelectionHash(`#/${m[1]}`)
    if (!target) return null
    const editor = parseEditorSegment(m[2], m[3])
    // STRICT, unlike the in-app suffix (which degrades a malformed path to
    // the bare agent): a standalone route with no editor half is a shell
    // with nothing to show, so a mangled tail is not a standalone route at
    // all; it boots the NORMAL shell and takes the ordinary
    // route-correction path there.
    if (editor === null) return null
    return { target, changes: false, editor, standalone: true, theater: false }
  } catch {
    return null
  }
}

// The shared mode/path tail of both editor grammars. No mode segment means
// "open with no file" (mode normalized to "file"); malformed
// percent-encoding in the path degrades to no editor half (the same "treat
// as no/invalid deep link" rule parseSelectionHash applies) rather than
// throwing at module init.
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

// Parse a hash into a route. A hash that names no valid target is home.
// Exported for the round-trip tests only (`routeHash` likewise): the grammar
// must stay an exact inverse pair, and that is only checkable from outside.
export function parseRoute(rawHash: string): Route {
  // THE QUERY TAIL COMES OFF FIRST. Every grammar below is end-anchored, so a
  // trailing `?view=theater` or editor view would make each of them fail to
  // match; peeling it here is what lets one tail ride every position shape
  // without a second parser per shape. Each part goes back on only where the
  // position can carry it: theater where a pane fills the screen, the view
  // where an editor has a file, which is the same rule `routeHash` writes by.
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
  // The standalone editor's grammar is prefix-disjoint from everything else
  // (`#/editor/…` vs `#/agent/…`, `#/project/…`, `#/terminal/…`), so its
  // position in this ladder decides nothing; it goes first as the most
  // specific shape.
  const standalone = parseStandaloneEditorRoute(hash)
  if (standalone) return standalone
  const direct = parseAddress(hash)
  if (direct) {
    return { ...direct, changes: false, editor: null, standalone: false, theater: false }
  }
  // The editor suffix is tried before the changes suffix, which is what keeps
  // the two mutually exclusive: a file literally named "changes" must resolve
  // as an editor route, never as a changes route with a mangled tail. Every
  // regex here is end-anchored, so no hash parses two ways.
  const editor = parseEditorRoute(hash)
  if (editor) return editor
  if (hash.endsWith(CHANGES_SUFFIX)) {
    const address = parseAddress(hash.slice(0, -CHANGES_SUFFIX.length))
    if (address) return { ...address, changes: true, editor: null, standalone: false, theater: false }
  }
  return { target: null, changes: false, editor: null, standalone: false, theater: false }
}

// The hash for a route. Home is the empty hash; a suffix only applies on top of
// a focused target and at most one is emitted, the editor winning over changes,
// which `parseRoute` mirrors by trying the editor suffix first. A pathless
// editor suffix carries no mode segment, so a pathless route's mode normalizes
// to "file" on the way back in.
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
  // The standalone form replaces the whole address rather than riding as a
  // suffix, and is session-slot only with no changes screen: an extra-tab
  // target serializes by its session id alone and a changes flag is dropped,
  // which the parser mirrors. A standalone route that lost its session, or its
  // editor half, falls through to the ordinary grammar.
  if (route.standalone && route.editor && route.target !== null) {
    // The root half is the selection grammar with `#/editor` in front of it,
    // the exact inverse of the parser's peel.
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

// The one rule a standalone editor address is spelled by: an agent is named by
// its session-slot tab, which is the only form the parser can produce, and a
// terminal is already its own whole spelling.
//
// Lossy on purpose from a selection: an extra tab's id is dropped in favour of
// the slot's, mirroring that normalization. From an editor root there is no tab
// id to drop, so the step is the plain inverse of `editorRootForTarget`.
function slotTargetFor(target: SelectedTarget | EditorRoot): SelectedTarget {
  if (target.kind === "terminal") return target
  return {
    kind: "agent",
    sessionId: target.sessionId,
    tabId: slotTabTargetId(target.sessionId),
  }
}

// The screen a route puts the mobile shell on. This is the whole derivation:
// screen state is never tracked independently of the route.
function routeScreen(route: Route): MobileScreen {
  if (!route.target) return "home"
  return route.changes ? "changes" : "terminal"
}

// What `syncUrl` compares to decide push versus replace. Deliberately not
// `routeScreen`, whose output IS `mobileScreen`: folding the editor bit in
// would leak an "editor" screen into the mobile shell. Opening the editor
// changes the key, so it pushes; switching files inside it does not.
//
// The subject leads it, so moving to another agent or terminal pushes and Back
// walks the ones the user visited in reverse.
export function routePushKey(route: Route): string {
  return `${routeSubject(route)}|${routeScreen(route)}${route.editor ? "+editor" : ""}${route.standalone ? "+standalone" : ""}`
}

// What a route is about, at the granularity Back moves by: every tab and every
// terminal is a position of its own, an agent's dock terminals included. The
// part typing goes to is not, so moving focus between the parts on screen, or
// changing the layout, never makes a step.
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

// What an agent's address names when it names its target alone: an agent tab
// with no terminal, or a terminal of the dock under the first tab.
function impliedAgentAddress(target: SelectedTarget): AgentAddress {
  if (target.kind === "agent") return { tabId: target.tabId, terminalId: null }
  const sessionId = ownerSessionId(target.owner) ?? ""
  return { tabId: slotTabTargetId(sessionId), terminalId: target.terminalId }
}

// The standalone editor's address for a root, optionally carrying the file
// position the affordance should hand over. Pure, and built on `routeHash` so
// the open-in-new-tab anchors can never drift from the parser's grammar.
export function standaloneEditorHash(
  root: EditorRoot,
  editor: Route["editor"] = null,
): string {
  return routeHash({
    target: slotTargetFor(root),
    changes: false,
    editor: editor ?? { mode: "file", path: null },
    standalone: true,
    // The editor surface has no PTY to give the height to, so it never carries
    // the modifier. Stated rather than left to `theaterSerializable` to drop.
    theater: false,
  })
}

// Move THIS tab to the standalone editor at a file, for the phone, where the
// in-page overlay does not render. It is a plain fragment navigation, the same
// one an anchor to that address makes: the browser pushes an entry from the
// address the user is on, and the router follows the URL into the standalone
// surface, so Back lands exactly where the user came from.
export function openStandaloneEditorInThisTab(
  root: EditorRoot,
  editor: NonNullable<Route["editor"]>,
): void {
  pushHashAfterModals(standaloneEditorHash(root, editor))
}

// Where the standalone editor's Up control goes on a phone, by name: the
// editor's parent, the screen it is about, whichever surface opened it (the
// Changes list, an agent's or a terminal's menu, or a link). An agent's is its
// Changes screen, the screen about its files, and a standalone agent has one
// too (it asks the folder). A terminal root has no Changes screen, so it is the terminal's
// own screen; a session-owned terminal never gets here, because its editor is
// its agent's (`editorRootForTarget`).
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

// The standalone editor's Up: a PUSH to the named destination above, never a
// step back through history, which has no floor when the editor was opened in
// a fresh tab. The router follows the address out of the standalone surface;
// the open buffers' drafts are kept in the draft cache as for any other exit.
export function leaveStandaloneEditor(root: EditorRoot): void {
  pushHashAfterModals(standaloneEditorUpHash(root))
}

// A plain fragment navigation, which pushes an entry the router then follows.
// Started from a menu, it waits for the menu's own entry to go first, or Back
// from the destination would land on that entry and not move.
function pushHashAfterModals(hash: string): void {
  if (typeof location === "undefined") return
  const go = () => {
    location.hash = hash
  }
  if (!dropModalEntriesBeforeMove(go)) go()
}

// The address the screen currently stands for. Exported for the routing tests
// only, which hold it against the address bar after every move.
export function screenAddress(): string {
  return routeHash(currentRoute())
}

// The route the app currently holds in state.
function currentRoute(): Route {
  const target = state.selectedTarget
  const er = state.editorRoute
  // The editor arm is serialized only while it names the SAME root the focused
  // target resolves to: in the one window where they can disagree (the
  // editor's target vanished and the selection prune is navigating away before
  // the editor prune clears the state), the URL must not carry a dead editor
  // suffix on the new address.
  const editor =
    er !== null && target !== null && sameRoot(editorRootForTarget(target), er.root)
      ? { mode: er.mode, path: er.path, view: er.view }
      : null
  if (target === null && state.routeNotFound?.kind === "terminal") {
    // The address of a terminal that is not found is that terminal's.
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
    // The surface bit, so a file switch inside the standalone tab writes the
    // standalone grammar back rather than silently converting the address to
    // the in-app form.
    standalone: state.standaloneEditor && editor !== null,
  }
}

// What the address of the agent behind a target names: the part typing goes
// to. An agent's tab is named alone; a terminal of its dock is named with the
// tab on top of the agent on a computer, so a reload or Back puts that tab back
// above it. A phone shows one part, and its address names that part alone.
function currentAgentAddress(target: SelectedTarget): AgentAddress | null {
  if (target.kind === "agent") return { tabId: target.tabId, terminalId: null }
  if (target.owner.kind !== "session") return null
  const sessionId = target.owner.sessionId
  return {
    tabId: isMobileViewport() ? slotTabIdFor(sessionId) : shownStackTab(sessionId),
    terminalId: target.terminalId,
  }
}

// The provider tab on top of an agent's stack while typing goes to its dock:
// the one this page last showed, a reload included, while it still exists.
function shownStackTab(sessionId: string): string {
  const session = state.spine?.sessions.find((s) => s.id === sessionId)
  const shown = state.stackTabs[sessionId] ?? readStackMemory(sessionId).tab
  if (shown !== null && session?.tabs.some((t) => t.id === shown)) return shown
  return slotTabIdFor(sessionId)
}


// Bring the URL in line with the app's current position: pushes on a screen
// change, replaces within one screen. `mode: "replace"` forces a replace for a
// move the user did not ask for (a restore, or leaving the not-found screen).
// A replace made inside `fallBackTo` may instead go back to the exact entry
// behind (see `traverseOnto`).
//
// Best-effort and never throws at its caller: browsers rate-limit history calls
// and every call site runs after the screen has already moved, so a refusal
// propagating would leave the screen and the URL disagreeing. This is the one
// place a position is written, which is what makes the one guard enough. The
// only other history writes are an open modal's own entry, which names no
// position (`reconcileModalEntries`, guarded the same way); a write while one
// is up takes those entries away first (`dropModalEntriesBeforeMove`).
function syncUrl(mode?: "replace" | "push"): void {
  if (typeof history === "undefined" || typeof history.replaceState !== "function") {
    return
  }
  // A fallback's traversal is pending: anything written now would land on the
  // entry being left. The newer position is kept in state instead, and the
  // landing writes it (`landTraversal`).
  if (pendingTraversal !== null) {
    pendingTraversal.newerIntent = true
    // A newer write is what the landing writes now, not the fallback that was
    // waiting for it.
    pendingTraversal.fallback = undefined
    return
  }
  const next = routeHash(currentRoute())
  const current = currentHash()
  // Belt and braces: when the address is already what we would write, the
  // branch below would take the replace arm anyway (an unchanged hash is an
  // unchanged screen) and rewrite the identical URL. Skipping the write is
  // cheaper and keeps `history.state` untouched, but nothing depends on it.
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

// THE ONE PATH EVERY IN-PLACE REWRITE TAKES. When the entry right behind or
// right ahead, written by this page, already holds the address, the page goes
// onto that entry by its exact key instead of writing a copy beside it, so no
// two neighbouring entries are ever the same place. Otherwise the entry the
// page is on is rewritten. Without the Navigation API there is no exact key to
// go to, and it rewrites.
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
    // A rewrite keeps the entry's identity and what is behind it, and records
    // its new position.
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

// The address this page wrote into each entry, by Navigation API key: what a
// rewrite compares its neighbours against. Only entries this page load wrote
// or labelled are here, so nothing outside dux is ever gone onto.
const writtenAddresses = new Map<string, string>()

function noteWrittenEntry(address: string): void {
  const here = navigationApi()?.currentEntry
  if (here) writtenAddresses.set(here.key, address)
}

// --- History entry labels ---------------------------------------------------
//
// Every entry dux writes carries a label in `history.state`: this page load's
// token, an id, the position the entry holds, and the entry immediately behind
// it. It exists for ONE decision, `traverseOnto`.

// This page load's token. A label written by an earlier load of the page, or
// by another browser tab, carries a different one and is never trusted. Not a
// secret, only a disambiguator, so no secure-context API is needed (dux is
// routinely served over plain HTTP).
const PAGE_SESSION = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`

interface EntryLabel {
  session: string
  id: number
  // `positionKey` of the address the entry was written with.
  key: string
  // The entry immediately behind, as it was when this one was pushed: its
  // label, its position then, and the Navigation API key of its slot (absent
  // where the browser has no Navigation API). Null when nothing behind is
  // known (the entry was not pushed by this page).
  prev: { id: number; key: string; navKey?: string } | null
}

let nextEntryId = 1

// The position every entry this page labelled holds NOW, by id. A label's
// `prev.key` is what that entry held at push time, but the entry can be
// rewritten afterwards (a correction, a fallback), and only this record sees
// that.
const labelledEntryKeys = new Map<number, string>()

// What counts as "the same place" for the fallback: the position Back moves by
// (`routePushKey`), plus theater, which pushes an entry of its own.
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

// The browser's Navigation API, or null where it has none. It is what lets the
// fallback name an exact entry: `history.back()` is relative, and a relative
// step queued behind a Back the user already pressed lands one entry further,
// possibly outside dux.
function navigationApi(): Navigation | null {
  if (typeof window === "undefined") return null
  const nav = (window as { navigation?: Navigation }).navigation
  if (!nav || typeof nav.traverseTo !== "function" || typeof nav.entries !== "function") {
    return null
  }
  return nav
}

// The entry the page is on, for the entry about to be pushed over it. An entry
// this page did not write (the one the page loaded on, or a fragment
// navigation) is labelled first, with nothing known behind it: it is this
// page's own entry from now on.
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

// Set while a fallback runs (`fallBackTo`): its replace may become a traversal.
let fallbackWrite = false

// dux's own traversal while it is pending (a fallback's, or one taking modal
// entries away). `newerIntent` records that something asked for a URL write
// meanwhile: a click, or another fallback. That position is held in state, and
// the landing writes it rather than letting the landed entry's older address
// overwrite it. `fallback` says that write is a fallback's (`fallBackTo`) and
// keeps its mode, so the landing runs it as one, with its step back onto an
// entry that already names the destination. `then` is a move waiting for the
// landing that state does not hold (a fragment navigation, a reload). `stay`
// is the return onto a modal's own entry, `navKey`: landing there is back onto
// the page on screen, which never moved, so there is no route to apply, and
// applying it could write the address and take that entry away again. A
// landing anywhere else is another navigation, and `lost` says the return
// will not arrive.
interface PendingTraversal {
  newerIntent: boolean
  stay?: { navKey: string; lost: () => void }
  fallback?: { mode: "replace" | "push" | undefined }
  then?: () => void
}
let pendingTraversal: PendingTraversal | null = null

// Run a navigation that falls back from something that disappeared. Its write
// is a rewrite like any other (`rewriteEntry`); the mark carries it across a
// modal entry being taken away first, so it still runs as a fallback there.
function fallBackTo(navigate: () => void): void {
  const outer = fallbackWrite
  fallbackWrite = true
  try {
    navigate()
  } finally {
    fallbackWrite = outer
  }
}

// Leave an entry whose tab went away, moving the way the user was going so
// every Back and Forward visibly moves, and say where they are now:
//
// - Forward goes on to the entry ahead by its exact key; with nothing ahead it
//   lands on the agent, or, when that is the place Forward just left, goes back
//   onto the entry it came from.
// - Back lands on the agent, onto the entry behind when that already names it;
//   when the agent is the place Back just left, it goes on past it to the next
//   place behind.
//
// `destination` is the address the fallback shows; `fallback` shows it.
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

// The address a fallback onto `target` will show from the route being resolved:
// its editor, changes screen and theater ride along.
function addressShowing(target: SelectedTarget, changes?: boolean): string {
  return routeHash({
    ...currentRoute(),
    target,
    stack: null,
    changes: changes ?? false,
    theater: pendingTheater ?? state.theater,
  })
}

// The entry the page is walking onto by itself past a taken-away one, and
// whether the landing being handled is that walk's: it was already announced,
// so it does not announce itself a second time.
let walkingPastTo: string | null = null
let quietLanding = false

// The fragment of a history entry's URL: the address dux reads.
function addressOf(url: string | null | undefined): string {
  if (!url) return ""
  const at = url.indexOf("#")
  return at === -1 ? "" : url.slice(at)
}

// What an address is, in the words a toast uses.
function placeName(address: string): Prose {
  const target = parseRoute(address).target
  if (target === null) return prose`the workspace`
  const sessionId = targetSessionId(target)
  const session = state.spine?.sessions.find((s) => s.id === sessionId)
  if (session) return prose`${chip(sessionLabel(session))}`
  return prose`a terminal`
}

// Whether the entry holding `navKey` sits exactly `steps` entries behind the
// one the browser is on.
function exactlyBehind(nav: Navigation, navKey: string, steps: number): boolean {
  const here = nav.currentEntry
  const target = nav.entries().find((entry) => entry.key === navKey)
  return !!here && !!target && target.index === here.index - steps
}

// Traverse to the entry holding `navKey`, by its key and never relatively, as
// the pending traversal (`PendingTraversal` says what waits for the landing).
// Returns false when the browser refused to start it.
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
  // A traversal onto the entry the page is already on (the user's own Back got
  // there first) fires no popstate, so the promise lands it too. Chrome can
  // settle the promise before it fires the traversal's popstate, which is then
  // the same landing arriving on whatever the landing wrote, and is ignored.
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

// The browser has traversed while dux's own traversal was pending. With
// nothing newer asked for, the app renders the entry it landed on. Otherwise
// the newer position, which state still holds, is written: over the landed
// entry when that names the same position or something that has since
// vanished, as a new entry when it is a different position. A fragment
// navigation waiting for the landing runs last.
function landTraversal(): void {
  const pending = pendingTraversal
  pendingTraversal = null
  // Modal entries wait for a pending traversal; this is where they stop.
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
  return ownerHasTerminal(spine.terminals, target.owner, target.terminalId)
}

// What a popstate or hashchange does: land a pending traversal of dux's own,
// close the modals whose entries the browser left, or otherwise follow the URL.
// A landing on a modal entry that is no longer a place moves on instead.
function onTraversal(): void {
  // A browser fires popstate and then hashchange for one navigation: the second
  // event is the same landing, not a new one.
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

// --- Modal entries ------------------------------------------------------------
//
// An open dialog, sheet or menu (`modalHistory`) holds ONE history entry of its
// own, pushed at the address the page is already on, so the browser's Back and
// a phone's back gesture close it and leave the page where it is. The entry
// names no position: its address is the page's, and only `history.state`
// (`duxModal`) tells it apart. Closing the modal any other way (Cancel, a
// confirm, Escape, an outside press, its target vanishing) takes the entry
// away again, so a later Back never stops on something already closed. Taking
// it away is a traversal to the exact entry behind it, by key, made only while
// the browser is parked on that modal's own labelled entry and nothing else is
// traversing. Where the browser has no Navigation API none of this happens and
// no entry is pushed, so Back behaves as it always did there.

interface ModalEntry {
  // The `OpenModal` the entry belongs to.
  modalId: number
  // The modal id written into the entry's state, which is the one it was
  // pushed or last rewritten for: an entry can pass to another modal without
  // the browser being on it to rewrite it.
  labelId: number
  // The Navigation API keys of the entry and of the entry pushed over.
  navKey: string
  behindNavKey: string
}

// The modal entries above the page's own entry, oldest first. Unless the user
// has just traversed, the browser is parked on the last one.
let modalEntries: ModalEntry[] = []
let modalReconcileQueued = false
// A return onto modal entries (`returnToModalEntries`) is waiting for the
// browser's own traversal to finish; until it has started its own, the entries
// say where the browser is going rather than where it is.
let modalReturnWaiting = false

// Bring the modal entries in line with the open modals once the commit that
// opened or closed them has finished, so a menu that closes in the same commit
// as the dialog it opened is seen as one change.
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

// Whether the browser is parked on this modal entry: its key, and its label.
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
  // Nothing is written while a traversal is pending: dux's own lands through
  // `landTraversal`, and the browser's through popstate, both of which come
  // back here.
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
      // The browser is somewhere else: those entries are not dux's to remove,
      // and no longer places either.
      retireModalEntries(stale)
    } else if (stale.length === 1 && fresh.length > 0) {
      // A modal closed and another opened in the same commit (a menu item
      // opening its dialog): the entry passes to the new one rather than being
      // taken away and pushed again.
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
      // Pushing waits for the landing, which reconciles again.
      if (traverseExactly(nav, stale[0].behindNavKey, { newerIntent: false }, () => {})) {
        return
      }
    }
  }
  if (fresh.length > 0 && !userActivated()) {
    // Chrome marks the entry a page pushes over without a user activation as
    // one its Back skips, which would carry the Back meant for this modal past
    // the page, possibly out of dux. A modal nobody opened by hand (one the
    // app raised by itself) therefore keeps today's Back.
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

// A popstate while modal entries are up. The modals whose entries the browser
// left are closed, top first, exactly as their own Cancel would close them.
// Returns true when the browser is still on the page those modals were opened
// over (one of their entries, or the page's own) or is on its way back to one
// that stayed open, so the page must not move.
function leaveModalEntries(): boolean {
  if (modalEntries.length === 0) return false
  const here = navigationApi()?.currentEntry?.key
  const at = modalEntries.findIndex((entry) => entry.navKey === here)
  if (at === modalEntries.length - 1) return false
  const left = modalEntries.slice(at + 1)
  const stayed = at >= 0 || here === modalEntries[0].behindNavKey
  modalEntries = modalEntries.slice(0, at + 1)
  const held = new Set(closeModals(left.map((entry) => entry.modalId)))
  // The modals that stayed open take the oldest of the entries left, in the
  // order they opened, so they stay one unbroken run above the entries kept;
  // the entries above them, whose modals closed, are retired.
  const staying = left.filter((entry) => held.has(entry.modalId))
  const kept = staying.map((entry, i) => ({ ...left[i], modalId: entry.modalId }))
  retireModalEntries(left.slice(kept.length))
  if (kept.length === 0) return stayed
  return returnToModalEntries(kept) || stayed
}

// A Back while the modal on top has no entry of its own (it opened with no
// user activation, so none could be pushed) moves the browser off the page's
// own entry. A modal that takes it as a step back inside (a cover's editor
// returning to its list) stays open, and the browser goes forward again onto
// the entry Back left, by its key, so the page under it never moves. Returns
// true when it did.
function stepBackInModalWithoutEntry(): boolean {
  const nav = navigationApi()
  const here = nav?.currentEntry
  const left = lastEntryKey
  if (!nav || !here || left === null || lastEntryIndex === null) return false
  if (here.index >= lastEntryIndex) return false
  const top = openModals().at(-1)
  if (top === undefined || !top.spent || !top.step()) return false
  // The Back is still finishing in a browser that runs traversals as tasks,
  // and a traversal started meanwhile would be refused.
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

// Back left the entries of modals that stayed open on purpose. The browser goes
// forward onto the top one again, by its key, so the next Back is theirs too.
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
  // The Back that brought the browser here is still finishing in a browser
  // that runs traversals as tasks (popstate fires while it is up), and a
  // traversal started now would be refused; the return waits for it.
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

// Whether the page holds a user activation now. A browser that cannot say is
// taken at its word that the push is the user's.
function userActivated(): boolean {
  if (typeof navigator === "undefined") return true
  const activation = (navigator as { userActivation?: { isActive?: boolean } }).userActivation
  return activation?.isActive ?? true
}

// A move while the browser is parked on a modal entry would land on top of
// that entry and strand the page's own entry behind it. So the modal entries
// are taken away first and the move is made on landing. Every modal still open
// loses its entry for good: the page moved under it. Returns true when the move
// was deferred.
//
// A URL write (`syncUrl`) is made on landing from the position state holds, as
// a fallback's newer position is (`landTraversal`), and a fallback's write runs
// as a fallback again, so it can still step onto an entry that already names
// its destination.
function dropModalEntriesBeforeWrite(mode: "replace" | "push" | undefined): boolean {
  const fallback = fallbackWrite ? { mode } : undefined
  return dropModalEntries({ newerIntent: true, fallback }, () => {
    if (fallback) fallBackTo(() => syncUrl(mode))
    else syncUrl(mode)
  })
}

// Any other move (a fragment navigation, a reload) runs as `then` on landing.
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

// Reload the page, the one place the app does (`reloadPage`), with the modal
// entries taken away first: a reload starts with no modals open, so an entry
// left current would be a stop Back spends on nothing.
export function reloadLeavingNoModalEntry(): void {
  if (!dropModalEntriesBeforeMove(reloadPage)) reloadPage()
}

// The Navigation API keys of every modal entry this page has taken away or
// left. Those entries are still in the browser's list, ahead of the page (a
// Back that closes a modal leaves its entry as the Forward one), and none of
// them is a place: a traversal that lands on one moves on (`stepOffRetiredEntry`).
const retiredModalKeys = new Set<string>()

function retireModalEntries(entries: readonly ModalEntry[]): void {
  for (const entry of entries) retiredModalKeys.add(entry.navKey)
}

// Where the browser was before the traversal now being handled, so a landing on
// a retired modal entry knows which way the user was going. Recorded after
// every push and every traversal.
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

// Every entry the browser has listed while this page was loaded, by Navigation
// API key, so a landing can tell an entry it already had (Back or Forward) from
// a new one (a link, an address typed into the bar).
const knownEntryKeys = new Set<string>()

// A traversal landed on a modal entry that holds no open modal: one this page
// retired, or one an earlier load of the page left behind. It moves on, by
// exact key, to the nearest entry that is a place, in the direction the user
// was going (or the other way when there is none that way). Returns true when
// it did.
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

// A page loaded onto a modal entry (a reload, by dux or by the browser, while a
// modal was open) has no modal for it: the modal state did not survive the
// load. The entry was pushed at the address of the one behind it, so the page
// steps back onto that one by its exact key, or, where it cannot, rewrites the
// entry as a plain one, so the first Back is never spent on nothing.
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

// The hash the browser is parked on, or "" where there is no browser to ask:
// the store is imported by the marketing site's static render, which runs under
// plain Node.
function currentHash(): string {
  if (typeof location === "undefined") return ""
  return location.hash ?? ""
}

// The URL to write for a hash. An empty target hash collapses to the bare path
// so the URL doesn't keep a dangling "#"; otherwise write just the hash,
// preserving path + query.
function historyUrlFor(hash: string): string {
  if (hash !== "") return hash
  if (typeof location === "undefined") return ""
  return (location.pathname ?? "") + (location.search ?? "")
}

// Whether writing `next` over `current` is a move Back should come out of.
//
// `routePushKey`, not `routeScreen`: the editor-open bit must push and pop like
// a screen without being one. `mode: "push"` is for a move the key cannot
// describe: entering theater is a position Back must come out of, while still
// being the terminal screen. Leaving theater and closing the editor push as
// well, deliberately, so Back after leaving re-enters the mode just dismissed
// rather than being a dead press.
function movesScreen(
  mode: "replace" | "push" | undefined,
  next: string,
  current: string,
): boolean {
  if (mode === "push") return true
  return routePushKey(parseRoute(next)) !== routePushKey(parseRoute(current))
}

// Adopt the route the URL currently names. Called from popstate, where the
// browser has already moved its cursor, so this only mirrors the destination
// into state and must never write the URL back.
function applyUrlRoute(): void {
  let route = parseRoute(currentHash())
  const phoneAddress = phoneEditorAddress(route)
  if (phoneAddress !== null) {
    rewriteEntry(phoneAddress)
    // Gone onto a neighbouring entry that already held it: that landing
    // applies the address.
    if (currentHash() !== phoneAddress) return
    route = parseRoute(phoneAddress)
  }
  // The surface bit follows the URL immediately, spine or no spine: which
  // shell renders must not wait on a fetch, and it is what lets the
  // standalone header's plain-anchor open-in-dux link (and a Back across it)
  // swap surfaces with no code of its own.
  if (route.standalone !== state.standaloneEditor) {
    setState({ standaloneEditor: route.standalone })
    // The surface bit decides which agents the attention count covers, so the
    // favicon dot must re-render the moment it flips (the other refresh
    // triggers are spine applies and bootstraps, which need not coincide).
    refreshAttentionChrome()
  }
  const spine = state.spine
  if (!spine) {
    // A popstate before the first spine landed. The route cannot be left to the
    // boot deep-link restore, which resolves the BOOT hash the browser has
    // since moved off: that either strands the address bar on an agent the app
    // never selects, or silently undoes the Back.
    //
    // So the pending boot link is replaced by where the browser actually is,
    // for `restoreDeepLink` to resolve against the first spine, and a route
    // naming home replaces it with null. Resolving a target needs a session
    // list, so nothing more can happen here.
    pendingDeepLink = route.target
    pendingDeepLinkStack = route.stack ?? null
    pendingDeepLinkChanges = route.changes
    pendingDeepLinkEditor = route.editor
    pendingDeepLinkTheater = route.theater
    return
  }
  if (!route.target) {
    // Home names no editor, so a Back that lands here closes an open one:
    // state only; the selection clear below is the URL's writer (and writes
    // nothing, since the browser is already parked on home).
    clearEditorStateSilently()
    // Through `selectSessionRoute`, not `clearSelection`, because pressing Back
    // to home is the user taking control: it must disarm the reconnect
    // deep-link intent, or a reconnect could yank them back to the agent they
    // just left.
    selectSessionRoute(null)
    return
  }
  // Back and Forward land on an entry the browser already had; a link or an
  // address typed into the bar arrives on a new one, and resolves the way a
  // boot does.
  landing = landingKind()
  traversing = landing !== "new"
  try {
    resolveRoute(spine, route)
  } finally {
    traversing = false
    landing = "new"
  }
}

// The phone's editor address for the computer's in-page editor address, whose
// overlay a phone does not render; null for any other address.
function phoneEditorAddress(route: Route): string | null {
  if (!isMobileViewport() || route.standalone) return null
  if (route.editor === null || route.target === null) return null
  return standaloneEditorHash(editorRootForTarget(route.target), route.editor)
}

// How the page arrived at the entry it is on: back or forward onto one it
// already had, or onto a new one. Without the Navigation API an entry this page
// labelled is the only sign of a traversal, and its direction is unknown.
function landingKind(): "back" | "forward" | "new" {
  const here = navigationApi()?.currentEntry
  if (!here) return ownLabel(history.state) !== null ? "back" : "new"
  if (!knownEntryKeys.has(here.key)) return "new"
  return lastEntryIndex !== null && here.index > lastEntryIndex ? "forward" : "back"
}

let landing: "back" | "forward" | "new" = "new"

// The entry the last landing arrived on, and how many times the cursor had
// moved by then (pushes and landings). A rewrite since keeps the entry, so it
// updates the address this landing stands at.
let landedAt: { key: string | null; hash: string; moves: number } | null = null
let cursorMoves = 0

// Where the screen was before the landing being handled: the place Back or
// Forward left.
let addressLeft = ""

function sameLandingAgain(): boolean {
  if (landedAt === null || landedAt.moves !== cursorMoves) return false
  const key = navigationApi()?.currentEntry?.key ?? null
  return key !== null ? key === landedAt.key : currentHash() === landedAt.hash
}

// Set while a route Back or Forward landed on is being resolved. That entry was
// a position the user was on, so a bare agent address there means its first
// tab, the one it was written for, rather than whichever tab the agent
// remembers: following the memory would make Back land on the tab it was
// meant to leave.
let traversing = false

// Clear the editor's open state WITHOUT writing the URL, for the paths that
// must not write it: reconstitution, where the browser is already parked on an
// address naming no editor, and the spine prune, whose single URL writer is
// `pruneSelectionIfGone`. Everything user-initiated uses `closeEditor`.
//
// It also drops the standalone-surface flag, because a shell left up over a
// null `editorTarget` is a permanent boot spinner. Popstate is unaffected:
// `applyUrlRoute` re-syncs that flag from the URL before this runs.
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

// Has the open editor, on either surface, lost what it was rooted at? An editor
// does not outlive its target, but only a destructive confirm may discard typed
// text, and both surfaces compose those two rulings alike.
//
// Answering true owns the whole pass, so the ordinary selection and editor
// prunes do not also run: the editor prune would delete the very tabs a dirty
// hold protects, and the selection prune would blank the standalone tab.
function endOpenEditorIfRootGone(spine: Spine): boolean {
  const root = state.editorTarget?.root ?? state.editorRoute?.root ?? null
  if (root === null || rootIsLive(spine, root)) return false
  if (hasDirtyTabForRoot(root)) {
    // Hold the pass for this root: what vanished is the root that could have
    // saved this text, so the tab stays as it is until the confirm behind
    // `editorTargetGone` is answered, and the dead selection it holds resolves
    // then. Other dead roots have nothing on screen and are pruned as usual.
    const key = rootKey(root)
    pruneDeadEditorTabs(liveEditorRootKeys(spine), key)
    if (vanishedEditorAsked !== key) {
      vanishedEditorAsked = key
      setState({ editorTargetGone: root })
    }
    return true
  }
  // Nothing to lose: say what happened and let the ordinary prunes do the
  // leaving, which already lands on a real surface (pinned for the standalone
  // tab by "swaps the standalone tab to the ordinary shell when its session
  // vanishes" in storeRouting.test.ts).
  notifyWarning(vanishedEditorMessage(root))
  return false
}

// Which root the vanish question has already been asked about, so a second
// spine does not ask again. Module state rather than store state: it is about
// a question that was answered, not about anything the UI renders.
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

// Leave the vanished editor: drop its state and land on home. The confirm
// behind the dirty case calls this, and so does the clean case directly.
export function discardVanishedEditor(): void {
  setState({ editorTargetGone: null })
  clearEditorStateSilently()
  // There is no selection worth keeping once the editor is gone: the held
  // selection named the vanished root itself. Landing on home is the one URL
  // write in the pass, and it is a replace, because the address behind it
  // names a target that no longer exists and must not be re-enterable by
  // Back. A fallback, so when home is already the entry behind, the app goes
  // back to it instead. Both surfaces take this same exit.
  fallBackTo(() => selectSessionRoute(null, "replace"))
}

// Keep it open: the text stays on screen to be copied out, and nothing asks
// again for this root.
export function keepVanishedEditor(): void {
  setState({ editorTargetGone: null })
}

// Mirror a parsed route's editor half into state, directly and silently. The
// reconstitution path: it never calls `openEditor`, whose `selectSession` would
// re-write an address the browser is already parked on, and writes no URL
// itself. An editor half naming a session this spine does not have, or no
// editor half at all, closes an open editor as state only.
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
  // Keep the existing mount seed when it already points at this root:
  // `EditorBody` is keyed by the root key, so churning the seed would remount
  // it for nothing on every Back/Forward inside the same editor.
  const editorTarget =
    state.editorTarget !== null && sameRoot(state.editorTarget.root, root)
      ? state.editorTarget
      : { root, initialPath: path, initialMode: mode }
  // Re-canonical for the mode the store settled on (a terminal root's diff is
  // its file mode). An equal view keeps its object, so the paired popstate and
  // hashchange a fragment navigation delivers hand the editor ONE arrival, and
  // it can tell a spot it already went to from a new one by identity.
  const cur = state.editorRoute
  const parsed = canonicalEditorView(mode, path, route.editor.view)
  const view =
    cur !== null && sameRoot(cur.root, root) && cur.path === path && sameEditorView(cur.view, parsed)
      ? cur.view
      : parsed
  setState({ editorTarget, editorRoute: { root, mode, path, view } })
  if (path !== null) editorOpenFile(root, path, { mode })
}

// Does this spine still have the thing the root names? The two kinds are
// looked up in different lists, and both have to be, or a closed terminal
// would keep an editor open over a directory nothing is running in.
function rootIsLive(spine: Spine, root: EditorRoot): boolean {
  if (root.kind === "agent") {
    return spine.sessions.some((session) => session.id === root.sessionId)
  }
  return spine.terminals.some((terminal) => terminal.id === root.terminalId)
}

// Resolve a whole parsed route against a spine: the editor half first (state
// only), then the target half, which owns any URL correction. Shared by
// popstate, the boot deep-link restore, and the not-found retry, so all three
// reconstitute the editor identically.
function resolveRoute(spine: Spine, route: Route): void {
  if (route.target === null) return
  syncEditorStateFromRoute(spine, route)
  // The address wins over the pane's remembered mode while a route resolves,
  // because the route is the user's position: a shared theater link and a Back
  // out of theater both have to override that memory. Armed around the commit
  // and dropped in a `finally`, so a route resolving to not-found cannot leave
  // the override armed for the next selection.
  pendingTheater = route.theater
  try {
    resolveRouteTarget(spine, route.target, route.changes, route.stack ?? null, route.editor !== null)
  } finally {
    pendingTheater = undefined
  }
}

// The theater flag a route being resolved carries, consumed by the very next
// selection commit (see `theaterPatch`). Module state rather than a parameter
// threaded through five restore paths: every one of them ends in one of the
// three selection actions, and this is the one place that has to know.
let pendingTheater: boolean | undefined

// The theater half of a selection commit, landing in the SAME state patch as
// the target so `syncUrl` never writes an address from a half-applied
// position. With no route override in flight it is the row's own remembered
// mode; with one, the address wins and is written back to the memory, because
// following a link into theater is as much a choice as pressing the button.
function theaterPatch(target: SelectedTarget | null): { theater: boolean } {
  const explicit = pendingTheater
  // Always dropped, override or not: a route's flag belongs to the very next
  // commit and nothing else.
  pendingTheater = undefined
  const theater = (() => {
    if (target === null) return false
    const key = theaterMemoryKey(target)
    if (explicit === undefined) return readTheaterMemory(key)
    writeTheaterMemory(key, explicit)
    return explicit
  })()
  // Selecting a pane whose memory says theater is an entry like any other, and
  // selecting away from one is an exit: the side panels have to be captured and
  // restored on those transitions too, not only on the button's. The snapshot
  // itself is left to `withTheaterLayout`, which every commit that carries this
  // patch goes through: a caller's `extra` can still overrule the flag, and the
  // snapshot has to follow the value that wins.
  return { theater }
}

// Resolve a route's target against a spine and commit it, or record not-found
// when the agent it names is gone. The URL is not rewritten on the not-found
// path: the address the user is looking at stays truthful, and Forward still
// works.
function resolveRouteTarget(
  spine: Spine,
  target: SelectedTarget,
  changes: boolean,
  stack: AgentAddress | null,
  withEditor = false,
): void {
  let sessionId: string
  if (target.kind === "terminal") {
    // How a terminal route RESOLVES depends on its owner, so this is a switch:
    // an owner that is not a session cannot resolve through the session list and
    // must say what it resolves against instead.
    const owner = target.owner
    switch (owner.kind) {
      case "project":
        // A project terminal belongs to no session, so it resolves against the
        // project list on its own.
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
        // No owner to resolve against, so the only question is whether the
        // terminal is still there.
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
  // A terminal the address names that has closed is reported where the user
  // asked for it, on every arrival, Back included, never quietly swapped for
  // another part of the agent.
  if (target.kind === "terminal" && !ownerHasTerminal(spine.terminals, target.owner, target.terminalId)) {
    // An editor address is about the agent's worktree, which is still there:
    // the terminal it passed through is incidental, so the agent opens with its
    // editor and the address drops the terminal.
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
  // `changes` travels with the target rather than after it: `syncUrl` reads the
  // screen off state, so committing them separately would write the address
  // from a half-applied route and strip `/changes` off the URL being resolved.
  //
  // The `"replace"` is belt and braces (every caller is already parked on this
  // hash), passed so the call site states the intent: a restore, not a new
  // position.
  applyDeepLinkSelection(session, spine.terminals, target, "replace", changes, stack)
}

// The session a route target belongs to, or null for a terminal owned by
// something that is not a session. The lossy `ownerSessionId` is right here
// because every caller only asks whether there is session-scoped state to
// resolve; a non-session owner has none, whichever kind it is.
function targetSessionId(target: SelectedTarget): string | null {
  if (target.kind === "agent") return target.sessionId
  return ownerSessionId(target.owner)
}

// Retire the not-found screen once a spine carries the agent its URL names.
// Nothing else on the spine path clears the flag: the prune returns early with
// no selection to prune, so without this the screen sticks after the agent
// comes back, and on a phone it is the whole shell.
//
// Re-checking that the URL still names the flagged agent is belt and braces:
// any patch carrying a target already clears the flag. It stays because it
// makes "never re-read a stale hash" true by inspection.
function retryRouteNotFound(spine: Spine): void {
  const missing = state.routeNotFound
  if (!missing) return
  const route = parseRoute(currentHash())
  if (!route.target) return
  if (!missingIsBack(spine, missing, route.target)) return
  resolveRoute(spine, route)
}

// Whether the address still names what was missing and the spine now has it.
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

// The URL names an agent this workspace does not have. Clear the selection and
// hand the surfaces something truthful to render (see `AgentNotFound`); pressing
// Back onto a deleted agent is a normal thing to do.
function setRouteNotFound(sessionId: string): void {
  const prev = state.selectedSessionId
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
  switchChangesSubscription(prev, null)
}

// The URL names a terminal that has closed. Like an agent that is gone, the
// address stays as it is and the surfaces say so (see `TerminalNotFound`),
// offering a new terminal for the same owner.
function setTerminalNotFound(terminalId: string, owner: TerminalOwnerRef): void {
  const prev = state.selectedSessionId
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
  switchChangesSubscription(prev, null)
}

// A not-found screen has nothing for the in-app editor to be about, so it closes
// with no write: the address keeps naming what was asked for. The standalone tab
// keeps its surface, and says not found itself.
function notFoundEditorPatch(): Partial<DuxState> {
  return state.standaloneEditor ? {} : { editorTarget: null, editorRoute: null }
}

// The route parsed from the URL at module load, restored once the first spine
// lands (a target can't be resolved until the session list exists). One-shot:
// consumed (and cleared) on the first `applyWorkspace` so later spine refetches don't
// re-yank a user who has since navigated away.
const bootRoute: Route =
  typeof location !== "undefined"
    ? parseRoute(location.hash ?? "")
    : { target: null, changes: false, editor: null, standalone: false, theater: false }
// All three halves are mutable: a popstate that beats the first spine
// overwrites them with the address the browser actually moved to (see
// `applyUrlRoute`), so the restore resolves that rather than a boot hash the
// user has already left.
let pendingDeepLink: SelectedTarget | null = bootRoute.target
let pendingDeepLinkStack: AgentAddress | null = bootRoute.stack ?? null
let pendingDeepLinkChanges = bootRoute.changes
let pendingDeepLinkEditor = bootRoute.editor
let pendingDeepLinkTheater = bootRoute.theater

// Route a normalized route target onto an already-resolved session: restore a
// still-present terminal or extra tab, else fall back to the session-slot tab.
// Shared by every restore path so all of them honor tabs and terminals alike.
// `changes` is committed in the same patch as the target, never after it, so
// the URL is only ever written from a whole route.
function applyDeepLinkSelection(
  session: Spine["sessions"][number],
  terminals: readonly TerminalView[],
  target: SelectedTarget,
  urlMode?: "replace",
  changes?: boolean,
  stack?: AgentAddress | null,
): void {
  if (target.kind === "terminal") {
    // A handler per owner variant, not `if (owner.kind !== "session") return`.
    //
    // An early return is silent about which owner it declines and keeps
    // declining a third kind that has no other restore path, dropping the
    // user's position with no trace. Written as a match, a new variant cannot
    // be added without answering for it here.
    const terminal = target
    matchOwner(target.owner, {
      session: (owner) => {
        if (ownerHasTerminal(terminals, owner, terminal.terminalId)) {
          selectAgentAddress(session, terminal.terminalId, stack?.tabId ?? null, urlMode, changes)
          return
        }
        // The terminal the address was about has closed: say so, and put that
        // address back if something rewrote it meanwhile.
        setTerminalNotFound(terminal.terminalId, owner)
        syncUrl("replace")
      },
      // Project-terminal links restore through `applyProjectTerminalDeepLink`,
      // which resolves them against the project rather than a session, so they
      // never reach this function. Nothing to do, stated rather than implied.
      project: () => {},
      // Standalone links restore through `applyStandaloneTerminalDeepLink` for
      // the same reason, and never reach this function either.
      standalone: () => {},
    })
    return
  }
  if (
    !isFirstTab(session, target.tabId) &&
    session.tabs.some((t) => t.id === target.tabId)
  ) {
    // An extra-tab deep link: restore it only if the tab still exists, else fall
    // through to the session-slot tab. `persist: false` because merely FOLLOWING
    // a shared link must not rewrite the workspace-shared remembered tab for
    // everyone that opens it.
    selectTab(target.sessionId, target.tabId, { persist: false, urlMode, changes })
    return
  }
  if (!isFirstTab(session, target.tabId) && !isSlotTabOf(target.sessionId, target.tabId)) {
    // The tab the address names has closed, here or on another device.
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
  // A first tab named by its own id is the tab asked for; only the agent's own
  // address leaves the choice to the remembered tab.
  if (traversing || isFirstTab(session, target.tabId)) {
    selectTab(target.sessionId, session.slot_tab_id, { persist: false, urlMode, changes })
    return
  }
  selectSessionRoute(target.sessionId, urlMode, changes)
}

// Arrive at an address naming one of an agent's terminals and the tab above it.
// The terminal is what the address is about, so typing goes to it.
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

// Restore the boot URL against the first spine: the terminal when it still
// exists, else the session, else the not-found screen. The mobile shell lands
// on the screen the URL names, which is what makes an agent link open its
// terminal rather than leaving the hub on top of it. Nothing is pushed: the
// browser is already parked on this entry.
function restoreDeepLink(spine: Spine): void {
  const link = pendingDeepLink
  if (!link) return
  pendingDeepLink = null // one-shot, whatever the outcome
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

// Restore a project-terminal route against a spine, or say the terminal is not
// found when either the project or the terminal is gone.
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
    ownerHasTerminal(spine.terminals, owner, terminalId)
  ) {
    selectTerminal(terminalId, owner, { urlMode, changes })
    return
  }
  setTerminalNotFound(terminalId, owner)
}

// The standalone twin of `applyProjectTerminalDeepLink`: select the terminal
// when the workspace still carries it, and say it is not found when it is gone.
// There is no owner to check first, which is the only difference.
function applyStandaloneTerminalDeepLink(
  spine: Spine,
  terminalId: string,
  urlMode?: "replace",
  changes?: boolean,
): void {
  const owner: TerminalOwnerRef = { kind: "standalone" }
  if (ownerHasTerminal(spine.terminals, owner, terminalId)) {
    selectTerminal(terminalId, owner, { urlMode, changes })
    return
  }
  setTerminalNotFound(terminalId, owner)
}

// Deep-link intent re-armed on an events-socket reconnect, distinct from the
// boot `pendingDeepLink` one-shot: a reconnect can eject to the welcome screen
// while the agent is momentarily `detached`, wiping the hash, and the boot
// one-shot is spent. The route is captured before any spine apply can wipe it
// and restored only once the agent is back to `active`, since restoring while
// still `detached` ping-pongs with the eject.
//
// It carries the whole position, not just the target: `parseSelectionHash`
// reads `#/agent/<sid>/changes` as no link, so a target-only intent would drop
// a user reading changed files onto the terminal screen.
interface ReconnectDeepLink {
  target: SelectedTarget
  stack: AgentAddress | null
  changes: boolean
  armedAt: number
}
let reconnectDeepLink: ReconnectDeepLink | null = null

// How long the re-armed intent stays live, measured from the latest
// events-socket reopen, which `armReconnectDeepLink` refreshes `armedAt` on. A
// best-effort bound well above a normal provider resume: an agent that never
// returns to `active` within it gives up rather than chase indefinitely. A
// sleep gets a fresh window on the wake-triggered reopen, so this mostly only
// bites a resume that is genuinely stuck.
const RECONNECT_DEEPLINK_TTL_MS = 60_000

// Set by `ejectSelectionForReconnect` immediately around its own
// `selectSession(null)` call, and cleared (to `false`) by every OTHER entry
// into `selectSession`. This is how `restoreReconnectDeepLink` tells "the
// center pane's transient reconnect-eject just cleared the selection" apart
// from "the user deliberately navigated (including to home) on their own":
// only the former should be undone once the agent comes back.
let lastClearWasReconnectEject = false

// Capture the current route as the reconnect deep-link intent. Called from the
// events socket's reconnect `onOpen` BEFORE `loadWorkspace`, so the hash is read
// while it still names the agent (the transient eject happens later, during the
// spine apply).
function armReconnectDeepLink(): void {
  if (typeof location === "undefined") {
    reconnectDeepLink = null
    return
  }
  // Through `parseRoute`, never `parseSelectionHash`: the latter's regexes are
  // anchored, so a hash carrying the `/changes` suffix parses as null and the
  // whole reconnect would arm nothing.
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
  // The hash reads as home. This is either a genuine "nothing was deep-linked"
  // reconnect, OR a second (or later) reopen arriving after OUR OWN transient
  // eject already wiped the hash while the agent was still resuming from the
  // first drop. The boot one-shot is already spent, so if we discard the
  // still-armed intent here the user is stranded. Keep it alive and refresh its
  // `armedAt` so this fresh reopen grants the agent another full resume window.
  if (
    reconnectDeepLink &&
    Date.now() - reconnectDeepLink.armedAt <= RECONNECT_DEEPLINK_TTL_MS
  ) {
    reconnectDeepLink = { ...reconnectDeepLink, armedAt: Date.now() }
    return
  }
  reconnectDeepLink = null
}

// Re-restore a reconnect deep-link once the agent is present and active again.
// Runs on every spine apply while an intent is armed; it self-clears on success,
// on a genuine deletion, on a deliberate navigation away, or on TTL expiry, so
// it never re-yanks a user or chases a phantom session.
function restoreReconnectDeepLink(spine: Spine): void {
  const armed = reconnectDeepLink
  if (!armed) return
  const armedTarget = armed.target
  if (armedTarget.kind === "agent") {
    restoreSessionScopedReconnect(spine, armed, armedTarget.sessionId)
    return
  }
  // A handler per owner variant, not a predicate plus a nullable id: reducing
  // the owner to a nullable session id would silently drop an unhandled kind's
  // restoration intent, while the matcher's object literal is missing a key the
  // moment a variant is added, which is a compile error here.
  const terminal = armedTarget
  matchOwner(terminal.owner, {
    session: (owner) =>
      restoreSessionScopedReconnect(spine, armed, owner.sessionId),
    project: (owner) =>
      restoreAgentlessTerminalReconnect(spine, armed, terminal.terminalId, owner),
    // A standalone terminal restores on exactly the same terms as a project one
    // (no resume phase, no reconnect eject, so the selection normally survives
    // on its own), so it shares the restore rather than getting a near-copy of
    // it. The owner is passed through because it is what `selectTerminal` needs.
    standalone: (owner) =>
      restoreAgentlessTerminalReconnect(spine, armed, terminal.terminalId, owner),
  })
}

// The agentless half of `restoreReconnectDeepLink`: a terminal owned by a
// project or by nothing, which restore on identical terms.
//
// Neither has a resume phase and neither pane issues the reconnect eject, so
// the selection normally survives on its own and this disarms as a no-op. The
// one restorable gap is a selection cleared by our own eject while the intent
// was armed; any deliberate navigation disarms instead.
function restoreAgentlessTerminalReconnect(
  spine: Spine,
  armed: ReconnectDeepLink,
  terminalId: string,
  owner: Exclude<TerminalOwnerRef, { kind: "session" }>,
): void {
  const sel = state.selectedSessionId
  const cur = state.selectedTarget
  if (cur?.kind === "terminal" && cur.terminalId === terminalId) {
    // Still on the armed terminal: the route survived, nothing to undo.
    reconnectDeepLink = null
    return
  }
  if (sel !== null || cur !== null) {
    // The user moved somewhere else on their own; respect it.
    reconnectDeepLink = null
    return
  }
  if (!lastClearWasReconnectEject) {
    // A deliberate home navigation, not our eject.
    reconnectDeepLink = null
    return
  }
  if (Date.now() - armed.armedAt > RECONNECT_DEEPLINK_TTL_MS) {
    reconnectDeepLink = null
    return
  }
  // The owner must still be there too, where there IS one. A standalone
  // terminal has no owner that could have gone, so its existence is the whole
  // question; a project terminal's project must have survived as well.
  const ownerStillThere =
    owner.kind === "project"
      ? spine.projects.some((p) => p.id === owner.projectId)
      : true
  const exists =
    ownerStillThere && ownerHasTerminal(spine.terminals, owner, terminalId)
  if (!exists) return // keep waiting within the TTL (the spine may lag)
  // A replace: this restores the position the browser is ALREADY parked on
  // (the hash still names it, or our own eject rewrote it). Pushing would add
  // an entry per reconnect, so a flaky link would put an unbounded pile of
  // duplicates between the user and home.
  selectTerminal(terminalId, owner, {
    urlMode: "replace",
    changes: armed.changes,
  })
  reconnectDeepLink = null
}

// The session-scoped half of `restoreReconnectDeepLink`: an agent target, or a
// terminal owned by a session. `armedSessionId` is the session to wait for and
// is never null, because the caller reached here by MATCHING an owner variant
// that has one rather than by reducing an owner to a nullable id.
function restoreSessionScopedReconnect(
  spine: Spine,
  armed: ReconnectDeepLink,
  armedSessionId: string,
): void {
  const sel = state.selectedSessionId
  // The user actively moved to a DIFFERENT agent since we armed, respect it and
  // drop the intent so we never yank them back.
  if (sel !== null && sel !== armedSessionId) {
    reconnectDeepLink = null
    return
  }
  // A cleared selection (`null`) is ambiguous on its own: it is either the
  // transient reconnect-eject we are here to undo, or the user deliberately
  // navigating home (a "back to home" control, say) while the agent was still
  // resuming. `lastClearWasReconnectEject` disambiguates: only our own eject
  // leaves it `true`. A deliberate clear must disarm, not merely wait.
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
    // Genuinely gone (deleted here or by another client): a deletion legitimately
    // ejects to home, so drop the intent rather than resurrect a phantom.
    reconnectDeepLink = null
    return
  }
  // Wait until the agent has finished resuming (back to `active`). Until then we
  // stay armed: a still-`detached` agent is about to be ejected by the center
  // pane, and restoring now would just ping-pong with that eject.
  if (session.status !== "active") return
  // The agent is present and running again. If the eject already cleared the
  // selection, re-restore the captured route; if it never cleared, this is a
  // no-op. Either way, disarm.
  // A replace, for the same reason as the project-terminal branch above: this is
  // a restore of the position the URL already named, not a move the user made.
  if (sel !== armedSessionId) {
    applyDeepLinkSelection(
      session,
      spine.terminals,
      armed.target,
      "replace",
      armed.changes,
      armed.stack,
    )
  }
  reconnectDeepLink = null
}

// Select an agent session as the streamed target.
//
// Restores the agent's remembered tab-focus (`resolveFocusedTab`, backed by
// `SessionView.last_focused_tab`) by routing through `selectTab` when that tab
// is still live, so the wiring matches an explicit tab click. A read of the
// memory only: `selectTab` owns persisting an actual switch.
//
// Every caller is a user's request for the agent, so it also lets go of a tab
// resting on the idle screen after a clean exit (`endedInViewTab`): clicking the
// agent already in view is how the user asks for it to start again.
export function selectSession(id: string | null): void {
  const extra = id === null ? undefined : { endedInViewTab: null }
  // Asking for an agent names no part of it, so a phone opens it on the part
  // this device left it on. An address that names the agent is a position and
  // never comes through here.
  const session = id === null ? undefined : state.spine?.sessions.find((s) => s.id === id)
  const phoneTerminal = session === undefined ? null : phoneOpeningTerminal(session)
  if (id !== null && phoneTerminal !== null) {
    selectTerminal(phoneTerminal, { kind: "session", sessionId: id }, { extra })
    return
  }
  selectSessionRoute(id, undefined, undefined, extra)
}

// The screen half of a route commit. A selection carries it so the target and
// the screen land in ONE state patch, which is what lets `syncUrl` write a whole
// route; `undefined` means "the ordinary derivation" (a target is the terminal
// screen), and only a route that explicitly names `/changes` passes `true`.
function screenPatch(changes?: boolean): { mobileScreen: MobileScreen } | object {
  return changes ? { mobileScreen: "changes" as const } : {}
}

// The editor half of a selection commit. Moving to a session other than the
// open editor's closes the editor in the same patch, because the hash must name
// the visible position and dropping the suffix alone leaves the two
// disagreeing. Closing also drops the standalone surface flag, as every editor
// clear outside popstate does. `openEditor` overrides this patch with its own,
// which is how its selection move and its open land as one commit.
function editorSelectionPatch(target: SelectedTarget | null): Partial<DuxState> {
  const openRoot = state.editorRoute?.root ?? state.editorTarget?.root ?? null
  if (openRoot === null) return {}
  // Compared as ROOTS, not as session ids, so a terminal-rooted editor is kept
  // by a selection of its own terminal and closed by everything else. An
  // agent's editor keeps its old behavior for free: every tab and every
  // session-owned terminal of that agent resolves to the same agent root.
  if (target !== null && sameRoot(editorRootForTarget(target), openRoot)) return {}
  return { editorTarget: null, editorRoute: null, standaloneEditor: false }
}

// `selectSession` with control over how the URL is written. `urlMode:
// "replace"` is for a move the user did not make. `extra` is a state patch
// committed in the same `setState` as the selection, and so serialized by the
// same single `syncUrl` write, which is what lets a selection move and an
// editor open land as one history entry.
function selectSessionRoute(
  id: string | null,
  urlMode?: "replace",
  changes?: boolean,
  extra?: Partial<DuxState>,
): void {
  // Any deliberate selection (to an agent OR to null/home) means the user took
  // control. See `ejectSelectionForReconnect` below for the one carve-out.
  lastClearWasReconnectEject = false
  const prev = state.selectedSessionId
  if (id === null) {
    clearSelection(urlMode, extra)
    return
  }
  const session = state.spine?.sessions.find((s) => s.id === id)
  const focusedTab = session ? resolveFocusedTab(session) : null
  if (session && focusedTab !== null && !isFirstTab(session, focusedTab)) {
    // A remembered extra tab is still live: select it directly so the
    // hash/changes wiring and the persistence write match an explicit tab
    // click exactly.
    selectTab(id, focusedTab, { urlMode, changes, extra })
    return
  }
  const slotTab = session ? session.slot_tab_id : slotTabTargetId(id)
  setState(
    withTheaterLayout({
      selectedTarget: { kind: "agent", sessionId: id, tabId: slotTab },
      selectedSessionId: id,
      ...theaterPatch({ kind: "agent", sessionId: id, tabId: slotTab }),
      // Re-selecting the same session keeps its loaded data; a real switch
      // enters the loading window so the pane shows a spinner, not the
      // previous session's files.
      changes: prev === id ? state.changes : loadingChanges(id),
      ...editorSelectionPatch({ kind: "agent", sessionId: id, tabId: slotTab }),
      ...screenPatch(changes),
      // LAST, and the snapshot is decided around the whole merged patch for
      // exactly that reason: a caller's `extra` may carry a mode of its own
      // (the editor's suspend does), and it is the winning flag the snapshot
      // has to agree with.
      ...(extra ?? {}),
    }),
  )
  // Move the per-session changed-files subscription, THEN fetch; subscribing
  // before the GET means an invalidation that races the fetch is never missed.
  switchChangesSubscription(prev, id)
  syncUrl(urlMode)
  if (prev !== id) void restartChanges(id)
}

// The terminal a phone opens an agent on when the request names no part of it
// (a row of the list), or null when it opens on the agent: the view this
// device last left the agent in, or its terminals when the agent is stopped
// while one of them runs, because that is the only part with anything live in
// it. Opening it never starts the agent.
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

// The agent's terminal shown last on this device while it is still running,
// else the first in its dock.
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

// The phone's agent/terminals switch: show the part that is not on screen, the
// agent's tab this page showed last or the terminal used last. Another part is
// another position, so it pushes and Back flips back.
export function switchPhonePart(sessionId: string): void {
  const target = state.selectedTarget
  if (target?.kind === "terminal" && target.owner.kind === "session") {
    selectTab(sessionId, shownStackTab(sessionId), { persist: false })
    return
  }
  const terminal = lastShownTerminal(sessionId, dockTerminalIds(sessionId))
  if (terminal === null) return
  selectTerminal(terminal, { kind: "session", sessionId })
}

// Drop the focused target and land on home. The target is cleared FIRST so any
// synchronous re-render shows the fallback; the URL is written after, and the
// screen follows the empty target (see `setState`). Home names no editor, so
// an open one closes in the same commit (`editorSelectionPatch`).
function clearSelection(urlMode?: "replace", extra?: Partial<DuxState>): void {
  const prev = state.selectedSessionId
  setState(
    withTheaterLayout({
      selectedTarget: null,
      selectedSessionId: null,
      // Nothing focused is nothing to fill the screen with, so home is never in
      // theater; the pane's own memory is untouched and brings it back.
      theater: false,
      changes: emptyChanges(),
      ...editorSelectionPatch(null),
      ...(extra ?? {}),
    }),
  )
  // Drop the previous session's changed-files subscription; there is no global
  // watch to clear, so the cross-client clobber is gone by construction.
  switchChangesSubscription(prev, null)
  syncUrl(urlMode)
}

// The one carve-out to `selectSession`'s "any clear disarms the reconnect
// intent" rule, for the center pane's transient reconnect-eject and never for a
// user-initiated navigation. It marks this `selectSession(null)` as our own
// eject, so `restoreReconnectDeepLink` can tell it apart from a deliberate home
// navigation: only the former is undone once the agent is `active` again.
export function ejectSelectionForReconnect(): void {
  // A replace, not a push: the eject is transient (the reconnect re-restore
  // undoes it), so it must not leave a home entry between the user and the
  // agent they were on.
  selectSessionRoute(null, "replace")
  lastClearWasReconnectEject = true
}

// The center pane saw its agent's first tab end cleanly (`slotTabEndedInView`).
// The agent is still there, so its address is still true: the user stays on
// it, with no history write, and the tab rests on the idle screen rather than
// relaunching under someone who just quit it.
//
// The one exception is a reconnect still settling for this agent: there the
// stop is the transient one an events-socket drop reports, and the eject the
// reconnect restore knows how to undo is kept exactly as it was.
export function settleSlotTabExit(sessionId: string, tabId: string): void {
  if (reconnectArmedFor(sessionId)) {
    ejectSelectionForReconnect()
    return
  }
  const target = state.selectedTarget
  if (target?.kind !== "agent" || target.tabId !== tabId) return
  setState({ endedInViewTab: tabId })
}

// Whether a reconnect deep-link intent is live and names this agent, or a
// terminal it owns.
function reconnectArmedFor(sessionId: string): boolean {
  const armed = reconnectDeepLink
  if (!armed) return false
  if (Date.now() - armed.armedAt > RECONNECT_DEEPLINK_TTL_MS) return false
  const target = armed.target
  const armedSession =
    target.kind === "agent" ? target.sessionId : ownerSessionId(target.owner)
  return armedSession === sessionId
}

// Focus a specific provider tab of a session. Naming the session-slot tab is
// equivalent to `selectSession`. The changed files belong to the SESSION, so the
// subscription/fetch key off `sessionId` regardless of tab.
//
// Persists the choice as the agent's remembered tab-focus, fire and forget, so
// a later `selectSession` restores it on any client of the same server. Pass
// `persist: false` for a selection that must not rewrite that shared memory,
// such as following a link rather than stating an intent.
export function selectTab(
  sessionId: string,
  tabId: string,
  opts?: {
    persist?: boolean
    urlMode?: "replace"
    changes?: boolean
    // Same contract as `selectSessionRoute`'s: a patch committed in the same
    // setState, threaded through when a remembered tab diverts an
    // `openEditor` selection here.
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
  switchChangesSubscription(prev, sessionId)
  syncUrl(opts?.urlMode)
  if (prev !== sessionId) void restartChanges(sessionId)
  if (opts?.persist === false) return
  persistFocusedTab(sessionId, isSlotTabOf(sessionId, tabId) ? null : tabId)
}

// A click on a pill in the tab strip. Like `selectSession`, it is a request for
// the tab, so a tab resting on the idle screen after a clean exit lets go and
// can start again; `selectTab` itself keeps the rest for its internal callers.
export function clickTab(sessionId: string, tabId: string): void {
  selectTab(sessionId, tabId, { extra: { endedInViewTab: null } })
}

// Per-session bookkeeping for the fire-and-forget focus-tab PUT: only the
// latest intended `(generation, tabId)` is kept. Rapid tab switching settles
// out of order, so a stale generation whose value differs from the current
// intent re-issues a PUT (`shouldRefireFocusPut`), keeping the server's last
// write equal to the user's last click.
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

// Select a companion terminal as the streamed target. A session-owned terminal
// retains its owning session id so session-scoped UI keeps resolving; a project
// terminal has NO session context (`selectedSessionId` stays null and the
// changes pane shows its empty state, since changed files belong to a session's
// worktree, and the project's source checkout has no diff pipeline).
export function selectTerminal(
  terminalId: string,
  owner: TerminalOwnerRef,
  opts?: {
    urlMode?: "replace"
    changes?: boolean
    // Same contract as `selectSessionRoute`'s: a patch committed in the same
    // setState, so opening a terminal's editor is one navigation and one
    // history entry rather than a selection followed by an open.
    extra?: Partial<DuxState>
  },
): void {
  const prev = state.selectedSessionId
  // Lossy on purpose: `selectedSessionId` exists to scope session-only UI, so
  // "is this owner a session" is the entire question. Any other owner leaves it
  // null, which is exactly the state a project terminal already puts it in.
  const sessionId = ownerSessionId(owner)
  // The row record, not the workspace, which does not list a tab just added.
  const rowId = terminalRowOf(terminalId)
  if (rowId !== null) lastShownRowTab.set(rowId, terminalId)
  setState(
    withTheaterLayout({
      selectedTarget: { kind: "terminal", terminalId, owner },
      selectedSessionId: sessionId,
      ...theaterPatch({ kind: "terminal", terminalId, owner }),
      // Switching from the agent to one of its own terminals keeps the same
      // session's loaded changes; only a different session (or a project
      // terminal, which has none) enters loading/empty.
      changes:
        sessionId === null
          ? emptyChanges()
          : prev === sessionId
            ? state.changes
            : loadingChanges(sessionId),
      // A terminal of the editor's own session keeps the editor, and so does
      // the terminal whose OWN editor is open; anything else closes it, the
      // same rule as an agent selection.
      ...editorSelectionPatch({ kind: "terminal", terminalId, owner }),
      ...screenPatch(opts?.changes),
      ...(sessionId === null ? {} : dockTerminalPatch(sessionId, terminalId)),
      ...(opts?.extra ?? {}),
    }),
  )
  // The changed files belong to the SESSION, so subscribe/fetch the parent
  // session even when a companion terminal is the streamed target; a project
  // terminal drops the subscription entirely.
  switchChangesSubscription(prev, sessionId)
  syncUrl(opts?.urlMode)
  if (sessionId !== null && prev !== sessionId) void restartChanges(sessionId)
}

// What bringing one of an agent's terminals to the front of its dock changes:
// the dock remembers it, and a layout with the dock folded away opens so the
// terminal asked for is on screen. Arriving at the agent this way opens it the
// way a link naming the terminal does.
function dockTerminalPatch(sessionId: string, terminalId: string): Partial<DuxState> {
  writeStackMemory(sessionId, { terminal: terminalId })
  const stackTerminals = { ...state.stackTerminals, [sessionId]: terminalId }
  const dock = dockTerminalIds(sessionId)
  // A dock that was empty had no layout of its own: its first terminal opens
  // the way an arrival does.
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

// An agent's own terminals, in its dock's order.
function dockTerminalIds(sessionId: string): string[] {
  const own = (state.spine?.terminals ?? [])
    .filter((t) => t.owner.kind === "session" && t.owner.session_id === sessionId)
    .sort((a, b) => a.sort_order - b.sort_order)
  // A drag just made is the order on screen until the server confirms it.
  const order = state.pendingTerminalOrder
  return (order ? reorderById(own, order) : own).map((t) => t.id)
}

// Put an agent's stack in a layout from one of its controls (the dock strip's
// buttons, the floating layout pill, a divider drag that folded a part). The
// choice is remembered for this device, so the agent reopens in it. Both parts
// are held through the change and refit once at the layout they land in.
export function setStackLayout(sessionId: string, layout: ComputerLayout): void {
  if (state.stackLayouts[sessionId] === layout) return
  holdLayoutForGesture(0)
  writeStackMemory(sessionId, { layout })
  const stackLayouts = { ...state.stackLayouts, [sessionId]: layout }
  // A layout the user chose that folds away the part typing goes to moves
  // typing to the part left on screen, and the address, which names that part,
  // follows: a press, with no dialog up. The layout itself rides no address.
  const typing = typingAfterLayout(sessionId, stackLayouts)
  const moved = typing === null ? null : stackPartPatch(sessionId, typing)
  setState({ stackLayouts, ...(moved ?? {}) })
  if (moved !== null) fallBackTo(() => syncUrl("replace"))
}

// The part typing goes to once the selected agent's stack is in `stackLayouts`,
// read off the same model the stack draws from, or null when it is not on
// screen here.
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

// Record the layout an agent opened in, so it holds while the user works in
// it: the opening rule reads the address and the agent's state, and either can
// change under an open agent without that being a request to move anything.
// Not remembered: memory is what the user chose, not what an opening decided.
export function settleStackOpening(sessionId: string, layout: ComputerLayout): void {
  if (sessionId !== state.selectedSessionId) return
  if (state.stackLayouts[sessionId] !== undefined) return
  setState({ stackLayouts: { ...state.stackLayouts, [sessionId]: layout } })
}

// Make one part of an agent's stack the one typing goes to: a press into its
// terminal does it. Focus moving between the parts on screen is not a move to
// another position, so the address, which names the part typing goes to, is
// rewritten rather than pushed.
export function chooseStackPart(sessionId: string, ptyId: string): void {
  const patch = stackPartPatch(sessionId, ptyId)
  if (patch === null) return
  setState(patch)
  // Through the fallback's collapse: when the entry behind already names the
  // part pressed into, the page goes back onto it rather than writing a copy.
  fallBackTo(() => syncUrl("replace"))
}

// The store's half of moving typing to one part of an agent's stack, or null
// when it is already there.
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

// Hand the store the part typing actually goes to when the one it names is
// folded away. The view changed, not the position, so nothing is written to the
// address or to history: the address keeps naming what the link or Back named,
// and an open dialog keeps its own entry.
export function reconcileStackPart(sessionId: string, ptyId: string): void {
  setState(stackPartPatch(sessionId, ptyId) ?? {})
}

// The Start on a stopped agent's band or its short card: start its first tab,
// and put the stack back in the layout this device last chose for it, or the
// split.
export function startStoppedAgent(sessionId: string, tabId: string): void {
  setStackLayout(sessionId, layoutOnStart(readStackMemory(sessionId).layout))
  startDormantTab(sessionId, tabId)
}

// The terminal beside a closed one in an agent's dock, read off the dock as it
// stood before the close: the one to its right, else the one to its left, as
// long as it is still there.
function dockNeighbour(
  before: readonly TerminalView[],
  pendingOrder: string[] | null,
  now: readonly TerminalView[],
  sessionId: string,
  closedId: string,
): string | null {
  const own = (list: readonly TerminalView[]) =>
    list
      .filter((t) => t.owner.kind === "session" && t.owner.session_id === sessionId)
      .slice()
      .sort((a, b) => a.sort_order - b.sort_order)
  // The dock as it was drawn: a drag the server has not confirmed yet included.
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

// The tab beside a closed tab of a terminal row as it stood before the close,
// to its right else its left, or null when no other tab of the row is left.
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

// The agent alone once its dock has emptied under the user: the tab this page
// last showed. A dormant first tab stays resting (`heldFirstTab`).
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

// Spawn a new companion terminal for a session via REST. The 201 reply
// carries the new terminal id, so we focus it immediately, opening its PTY
// socket (`TerminalPane`), rather than waiting for a `terminal_created` frame.
// The terminal also lands in the spine via the `sessions.changed` refetch, which
// fills in its label/status; focusing first is safe because the PTY socket only
// needs the ids the create returned. A failure surfaces as a toast.
export function createTerminal(sessionId: string): void {
  const appliedAtStart = workspaceApplies
  terminalsApi
    .create(sessionId)
    .then(async (created) => {
      const id = created.terminal_id
      // A workspace that landed while the create was in flight and does not
      // list the new terminal may already have seen it end, and nothing would
      // clear a selection of a terminal that is gone. Ask the server's live
      // list before opening it, not the workspace document, which can still
      // predate the create; when it cannot answer, open it as usual.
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
        e instanceof Error ? e.message : "Could not create the terminal.",
      ),
    )
}

// Spawn a new project terminal (a plain shell at the project's repo root with
// no agent attached) via REST, then focus it, mirroring `createTerminal`.
export function createProjectTerminal(projectId: string): void {
  terminalsApi
    .createForProject(projectId)
    .then((created) => {
      noteCreatedRow(created)
      createdTerminalsNotYetListed.add(created.terminal_id)
      selectTerminal(created.terminal_id, { kind: "project", projectId })
    })
    .catch((e) =>
      notifyError(
        e instanceof Error ? e.message : "Could not create the project terminal.",
      ),
    )
}

// Spawn a new STANDALONE terminal (a plain shell in the user's home directory,
// owned by neither an agent nor a project) via REST, then focus it, mirroring
// `createTerminal`. It takes no id, because nothing has to exist first.
export function createStandaloneTerminal(): void {
  terminalsApi
    .createStandalone()
    .then((created) => {
      noteCreatedRow(created)
      createdTerminalsNotYetListed.add(created.terminal_id)
      selectTerminal(created.terminal_id, { kind: "standalone" })
    })
    .catch((e) =>
      notifyError(
        e instanceof Error
          ? e.message
          : "Could not create the standalone terminal.",
      ),
    )
}

// The row a create's answer names, learnt before any workspace document lists
// the new terminal, so its pane drives the row from its first frame.
function noteCreatedRow(created: { terminal_id: string; row_id?: string }): void {
  if (created.row_id !== undefined) noteTerminalRow(created.terminal_id, created.row_id)
}

// Terminals this page created that no applied workspace document has listed
// yet. A document made before such a terminal existed can arrive after the
// create's answer, so a document that leaves one out does not prove it ended.
const createdTerminalsNotYetListed = new Set<string>()

// A document left out a terminal this page just created. The server's live list
// says whether it is still running; once it says the terminal is gone, the
// selection is pruned the way it is for any ended terminal. When the list
// cannot answer, the terminal stays on screen and the next document asks again.
function checkCreatedTerminalStillRuns(terminalId: string): void {
  terminalsApi.list().then(
    (live) => {
      if (!Array.isArray(live) || live.some((t) => t.id === terminalId)) return
      if (!createdTerminalsNotYetListed.delete(terminalId)) return
      const spine = state.spine
      const target = state.selectedTarget
      if (spine === null || target?.kind !== "terminal" || target.terminalId !== terminalId) return
      pruneSelectionIfGone(spine, spine.sessions, spine.terminals, state.pendingTerminalOrder)
    },
    () => {},
  )
}

// Add a tab at the end of a terminal row and open it. A refusal (the row at its
// tab limit) is said in the server's words.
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
      notifyError(e instanceof Error ? e.message : "Could not add a tab to the terminal.")
    })
}

// A terminal row's tabs in the order just dragged, and, once the server has
// answered, when: the document sequence then and the revision the answer named.
export type PendingRowTabOrder = PendingTabOrder

// Put a terminal row's tabs in the order just dragged. The order shows at once
// and until the workspace catches up with it (`reconcilePendingRowTabOrder`); a
// refusal puts the row back and says why.
export function reorderTerminalRow(rowId: string, orderedIds: string[]): void {
  const entry: PendingRowTabOrder = { ids: orderedIds, answered: null }
  setState({ pendingRowTabOrder: { ...state.pendingRowTabOrder, [rowId]: entry } })
  terminalsApi.reorderRow(rowId, orderedIds).then(
    (reordered) => {
      // Only this request's own overlay: a later drag is waiting on its own answer.
      if (state.pendingRowTabOrder[rowId] !== entry) return
      const minRev = reordered?.min_workspace_rev ?? null
      // A document at or past the named revision may have arrived before this
      // answer; it is newer than the drag, so it shows now rather than at the
      // next document.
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
      notifyError(e instanceof Error ? e.message : "Could not reorder the terminal's tabs.")
    },
  )
}

// Open the confirmation for closing a terminal row, every tab of it.
export function openDeleteTerminalRow(rowId: string): void {
  setState({ deleteTerminalRowTarget: rowId })
}

export function closeDeleteTerminalRow(): void {
  setState({ deleteTerminalRowTarget: null })
}

// Close a terminal row, every tab of it, in one request. The selection leaves
// it through the spine prune, as it does for a closed terminal.
export function deleteTerminalRow(
  rowId: string,
  accepted: readonly string[] | null = null,
): Promise<AttachedBlocker[] | null> {
  return guardedChange(terminalsApi.removeRow(rowId, accepted), (e) =>
    notifyError(e instanceof Error ? e.message : "Could not close the terminal."),
  )
}

// The tab a press on a terminal row's list entry opens: the one this page last
// showed in the row while it is still there, else `terminalId`.
export function terminalRowLanding(terminalId: string): string {
  const terminals = state.spine?.terminals ?? []
  const rowId = terminals.find((t) => t.id === terminalId)?.row?.id
  if (rowId === undefined) return terminalId
  const shown = lastShownRowTab.get(rowId)
  return shown !== undefined && terminals.some((t) => t.id === shown && t.row?.id === rowId)
    ? shown
    : terminalId
}

// The tab last shown in each terminal row on this page, by row id.
const lastShownRowTab = new Map<string, string>()

// Open the close-terminal confirmation dialog for a companion terminal. The TUI
// always confirms before killing a terminal's running process, so the web does
// too.
export function openDeleteTerminal(terminalId: string): void {
  setState({ deleteTerminalTarget: terminalId })
}

export function closeDeleteTerminal(): void {
  setState({ deleteTerminalTarget: null })
}

// Resolve a terminal's owner from the spine: the terminal carries its owner, so
// this is a lookup by id and a conversion. Undefined when the terminal has
// already vanished.
export function findTerminalOwner(
  terminalId: string,
): TerminalOwnerRef | undefined {
  const terminal = state.spine?.terminals.find((t) => t.id === terminalId)
  return terminal ? ownerRefFromWire(terminal.owner) : undefined
}

// The DELETE endpoint for a terminal is nested under its owner, so which URL to
// call is an owner decision and gets an exhaustive switch of its own.
function terminalDeleteRequest(
  owner: TerminalOwnerRef,
  terminalId: string,
  accepted: readonly string[] | null,
): Promise<void> {
  switch (owner.kind) {
    case "session":
      return terminalsApi.remove(owner.sessionId, terminalId, accepted)
    case "project":
      return terminalsApi.removeForProject(owner.projectId, terminalId, accepted)
    // Un-nested, because there is no owner to nest under.
    case "standalone":
      return terminalsApi.removeStandalone(terminalId, accepted)
    default:
      return assertNever(owner)
  }
}

// Close a terminal via REST. The owner is resolved from the spine across every
// owner kind, since a session-only scan would make project terminals
// undeletable, and a terminal that already vanished is a no-op. A focused
// terminal's selection clears through the spine prune, not from here.
export function deleteTerminal(
  terminalId: string,
  accepted: readonly string[] | null = null,
): Promise<AttachedBlocker[] | null> {
  const owner = findTerminalOwner(terminalId)
  if (owner === undefined) return Promise.resolve(null)
  return guardedChange(terminalDeleteRequest(owner, terminalId, accepted), (e) =>
    notifyError(
      e instanceof Error ? e.message : "Could not close the terminal.",
    ),
  )
}

// --- Agent tabs -------------------------------------------------------------

// Add an extra tab to a session, then focus it. The 201 reply carries the new
// tab id; focus it immediately (opening its PTY socket, which launches it fresh)
// rather than waiting for the spine refetch, mirroring `createTerminal`. The "+"
// is disabled while a create is in flight so a double-click can't spawn two tabs.
// Agent tabs this page added that no applied workspace document has listed yet,
// for the same reason as `createdTerminalsNotYetListed`.
const addedAgentTabsNotYetListed = new Set<string>()

// A document left out an agent tab this page just added. The server's live read
// of the agent says whether the tab is still there; once it says the tab or the
// agent is gone, the selection is pruned the way it is for any closed tab. When
// the read cannot answer, the tab stays on screen and the next document asks again.
function checkAddedAgentTabStillThere(sessionId: string, tabId: string): void {
  sessionsApi.liveTabs(sessionId).then(
    (live) => {
      if (!Array.isArray(live?.tabs) || live.tabs.some((t) => t.id === tabId)) return
      pruneAddedAgentTab(tabId)
    },
    (e: unknown) => {
      if (e instanceof SessionsApiError && e.status === 404) pruneAddedAgentTab(tabId)
    },
  )
}

function pruneAddedAgentTab(tabId: string): void {
  if (!addedAgentTabsNotYetListed.delete(tabId)) return
  const spine = state.spine
  const target = state.selectedTarget
  if (spine === null || target?.kind !== "agent" || target.tabId !== tabId) return
  pruneSelectionIfGone(spine, spine.sessions, spine.terminals, state.pendingTerminalOrder)
}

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
      // A newly-added tab launches immediately (never dormant), so just focus it;
      // the pane subscribes on mount.
      selectTab(sessionId, created.tab_id)
    })
    .catch((e) => {
      clearInFlight()
      notifyError(e instanceof Error ? e.message : "Could not create the tab.")
    })
}

// Open the close-tab confirmation; closing always confirms. Two gestures do not
// come here: an agent's only tab, whose close the server refuses and whose menu
// item is disabled with the reason, and the Task Manager's first-tab row, which
// is a Stop and routes to `openStopAgent`.
export function openCloseTab(sessionId: string, tabId: string): void {
  setState({ closeTabTarget: { sessionId, tabId } })
}

export function closeCloseTab(): void {
  setState({ closeTabTarget: null })
}

// Open the stop-tab confirmation, from a running tab's menu. Stopping always
// confirms: it ends whatever the tab's session was doing.
export function openStopTab(sessionId: string, tabId: string): void {
  setState({ stopTabTarget: { sessionId, tabId } })
}

export function closeStopTab(): void {
  setState({ stopTabTarget: null })
}

// The server raises a stop's outcome as a status, so only a refused request
// toasts here; focus stays, since the pane now shows the tab's dormant card.
export function stopTab(
  sessionId: string,
  tabId: string,
  accepted: readonly string[] | null = null,
): Promise<AttachedBlocker[] | null> {
  return guardedChange(tabsApi.stop(sessionId, tabId, accepted), (e) =>
    notifyError(e instanceof Error ? e.message : "Could not stop the tab."),
  )
}

// Open the POLITE detach confirmation, from the agent's row menu.
// `killSessionPty` behind it asks every one of the agent's provider processes to
// shut down, waits the configured grace, then forces whatever is left; the agent
// stays in the list as Detached.
export function openStopAgent(sessionId: string): void {
  setState({ stopAgentTarget: sessionId })
}

export function closeStopAgent(): void {
  setState({ stopAgentTarget: null })
}

// Open the recreate-working-copy confirmation, from the agent's row menu.
export function openRecreateWorkingCopy(sessionId: string): void {
  setState({ recreateWorkingCopyTarget: sessionId })
}

export function closeRecreateWorkingCopy(): void {
  setState({ recreateWorkingCopyTarget: null })
}

// Open the FORCED stop confirmation, from the Task Manager's row for an agent's
// first tab. That row is a Force stop control, not a close: what the user is
// asking for on a process monitor is to end the process the row is showing
// numbers for, not to delete the tab it runs in. It is the immediate path, like
// everything else on that surface, so nothing waits out the shutdown grace; the
// agent still stays in the list as Detached.
export function openForceStopAgent(sessionId: string): void {
  setState({ forceStopAgentTarget: sessionId })
}

export function closeForceStopAgent(): void {
  setState({ forceStopAgentTarget: null })
}

// Close a tab via REST. Any tab may go, the slot tab included: the server hands
// the slot on and names the successor back as `promoted`, and reports
// `{ detached }` when the close took the agent's last live tab. An agent's only
// tab is refused by the engine.
//
// Nothing is optimistic: focus and latches move only once the DELETE resolves,
// or a failed request would leave the UI navigated away from a live tab with no
// rollback. Focus must leave the closed tab, since subscribing relaunches it.
export function closeTab(
  sessionId: string,
  tabId: string,
  accepted: readonly string[] | null = null,
): Promise<AttachedBlocker[] | null> {
  // The neighbour is read from the strip the user is looking at when they ask,
  // before the answer can change it.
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
      dropTabStarted(tabId)
      // Record the promotion before anything reads the slot: the spine is still
      // the pre-close one here, so `slotTabIdFor` would otherwise answer with
      // the tab that was just deleted.
      if (closed?.promoted) {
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
        // Typing is in the dock, but the closed tab was the one on top of it,
        // and the address names it: both move to the neighbour.
        if (state.selectedSessionId === sessionId && shownStackTab(sessionId) === tabId) {
          const onTop = neighbour ?? slotTabIdFor(sessionId)
          writeStackMemory(sessionId, { tab: onTop })
          setState({ stackTabs: { ...state.stackTabs, [sessionId]: onTop } })
          fallBackTo(() => syncUrl("replace"))
        }
        return
      }
      // Land on the tab beside the closed one, like a browser tab, DIRECTLY via
      // `selectTab`, not `selectSession`: the spine may still be stale at this
      // point (no `sessions.changed` refetch has pruned it yet), and
      // `selectSession` would resolve the remembered tab against that stale
      // spine, which can still name the tab we just deleted. With no neighbour
      // to name, whichever tab holds the slot NOW (the promoted one after a
      // slot close) is the answer.
      //
      // A replace, through a fallback: the closed tab is no place to come back
      // to, so its entry becomes the neighbour's, or the entry behind is gone
      // back to when it already names the neighbour.
      const landing = neighbour ?? slotTabIdFor(sessionId)
      fallBackTo(() => selectTab(sessionId, landing, { urlMode: "replace" }))
    })
  return guardedChange(closing, (e) =>
    notifyError(e instanceof Error ? e.message : "Could not close the tab."),
  )
}

// Reorder one agent's tab strip. `orderedIds` must be the complete set of its tab
// ids, validated server-side as a strict permutation. The optimistic overlay
// clears when the next spine confirms the order, or on error. Which tab holds
// the slot does not change.
export function reorderTabs(sessionId: string, orderedIds: string[]): void {
  const entry: PendingTabOrder = { ids: orderedIds, answered: null }
  setState({ pendingTabOrder: { ...state.pendingTabOrder, [sessionId]: entry } })
  const drop = () => {
    // Only this request's own overlay: a later reorder that replaced it is still
    // waiting on its own answer.
    if (state.pendingTabOrder[sessionId] !== entry) return
    const { [sessionId]: _dropped, ...rest } = state.pendingTabOrder
    setState({ pendingTabOrder: rest })
  }
  tabsApi.reorder(sessionId, orderedIds).then(
    (reordered) => {
      // Answered: the overlay now only bridges the wait for a document made
      // after this answer, which retires it whatever order it shows.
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
      // A rejected reorder is never reconciled by a spine, so the overlay would
      // linger forever.
      drop()
      notifyError(e instanceof Error ? e.message : "Could not reorder the tabs.")
    },
  )
}

// Retarget a tab's provider (effective on its next launch). Validated up front
// against the configured list, mirroring `changeAgentProvider`. Resolves `true`
// on success, `false` (after toasting) so a dialog can stay open.
export async function retargetTab(
  sessionId: string,
  tabId: string,
  provider: string,
): Promise<boolean> {
  if (!providerIsConfigured(provider)) {
    notifyError(providerNotConfigured(provider))
    return false
  }
  try {
    await tabsApi.patch(sessionId, tabId, provider)
    return true
  } catch (e) {
    notifyError(e instanceof Error ? e.message : "Could not change the provider.")
    return false
  }
}

// Make a tab the agent's first tab. Nothing is shown ahead of the server: the
// pin moves when the workspace document says so, on every device at once, and
// the server's status confirms it. A refusal says why.
export function makeTabFirst(sessionId: string, tabId: string): void {
  tabsApi
    .makeFirst(sessionId, tabId)
    .catch((e) =>
      notifyError(e instanceof Error ? e.message : "Could not make the tab the first tab."),
    )
}

// Explicitly start a dormant tab from its dormant card. Selection is immediate,
// because it is what the press meant and navigating away mid-flight must stick.
// The latch waits for the server's answer, so the card stays up and no PTY
// socket opens until the launch is dispatched: the socket path refuses a tab
// whose last run failed, and this route is the only way past that. A refusal
// leaves the card where it is and says why.
export function startDormantTab(sessionId: string, tabId: string): void {
  selectTab(sessionId, tabId)
  tabsApi
    .start(sessionId, tabId)
    .then(() => markTabStarted(tabId))
    .catch((e) =>
      notifyError(e instanceof Error ? e.message : "Could not start the tab."),
    )
}

// Latch a tab as started by this client so the dormant card does not sit in
// front of a launch already on its way. Only the card's own button needs it,
// for the gap between the server accepting the start and the spine reporting
// the tab live.
//
// `applyWorkspace` drops it when the tab goes live and equally when the spine
// says the run failed, which is the same launch coming back with a verdict.
// There is no timer: neither outcome arriving is not a state a clock improves.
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

// An extra tab's PTY socket found the tab gone (`isTabGone`), closed by another
// client mid-retry. The route will keep 404ing, so the started-dormant latch is
// cleared here: `applyWorkspace` only clears it once a tab goes live, which this
// one never will. The toast says why the pane stopped retrying.
export function handleTabGone(tabId: string): void {
  dropTabStarted(tabId)
  notifyError("This tab was closed elsewhere.")
}

// Open the discard-confirmation dialog for an unstaged file. The TUI confirms
// every discard because it's destructive: an untracked file is deleted, a
// tracked one loses its working-tree changes. The web mirrors that.
export function openDiscard(target: DiscardTarget): void {
  setState({ discardTarget: target })
}

export function closeDiscard(): void {
  setState({ discardTarget: null })
}

// Ask the server to discard a file's working-tree changes. The server re-derives
// the tracked/untracked distinction from live git status and rejects the command
// if the file is staged, so this never trusts the client about the destructive
// outcome.
//
// A destructive act is always confirmed once it lands, in words that say what
// went, so the caller hands over the row it discarded: a folded folder is many
// files, and a repository of its own goes with its history.
export function discardFile(sessionId: string, row: ChangedFileView): void {
  git
    .discard(sessionId, row.path, discardConfirmation(row))
    .then((went) =>
      notifySuccess(discardOutcome([row], went === undefined ? {} : { [row.path]: went })),
    )
    .catch((e) => notifyError(e instanceof Error ? e.message : "discard failed"))
}

export function openCommit(sessionId: string): void {
  setState({ commitTarget: sessionId, commitDraft: state.commitDrafts[sessionId] ?? "" })
}

// Closes Commit without committing, keeping its message for the agent while
// the agent exists. The box keeps the text too, so the dialog does not empty
// while it animates out.
export function closeCommit(): void {
  const target = state.commitTarget
  if (target === null) return
  const gone = state.spine !== null && !state.spine.sessions.some((s) => s.id === target)
  setState({
    commitTarget: null,
    commitDrafts: withCommitDraft(state.commitDrafts, target, gone ? "" : state.commitDraft),
  })
}

// A commit of `message` landed for `sessionId`: the message is no longer a
// draft, and Commit closes when it is still open on that agent with that text.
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

// Open the code-editor overlay for a session. Selecting the session first
// points the engine's changed-files watch at its worktree, so the file list
// comes from the same broadcast the changes pane uses. `initialPath` is seeded
// through `editorOpenFile`, so an external open uses the same preview model as
// the tree. Does not clear the session's tab list: `editorTabs` outlives
// `closeEditor` and only `editorClearSession` drops it.
export function openEditor(
  root: EditorRoot,
  initialPath: string | null = null,
  mode: EditorViewMode = "file",
  opts?: { urlMode?: "replace" },
): void {
  // An image path never opens in diff mode: there is no text to diff, so a
  // changed image clicked in the Changes pane (which asks for "diff") must
  // show the picture rather than dead-end on the binary-diff refusal. This
  // is the open choke point; `editorOpenFile` coerces too, and the render
  // keeps the image arm above the diff arm as defense in depth.
  const effectiveMode: EditorViewMode = editorMode(root, mode, initialPath)
  // The overlay does not render on a phone, so its address would be one the
  // screen cannot show (and would outrank the changes screen in the hash).
  // The phone's editor is the standalone surface in this same tab, the road
  // the Changes list takes, so an opener that reaches here goes there too.
  if (isMobileViewport()) {
    openStandaloneEditorInThisTab(root, { mode: effectiveMode, path: initialPath })
    return
  }
  const editorPatch: Partial<DuxState> & { theater: boolean } = {
    editorTarget: { root, initialPath, initialMode: effectiveMode },
    editorRoute: { root, mode: effectiveMode, path: initialPath },
    ...theaterSuspendPatch(),
  }
  // Tab seeding first: it touches only `editorTabs`, which the URL never
  // serializes, so ordering it before the route commit changes nothing the
  // history sees.
  if (initialPath !== null)
    editorOpenFile(root, initialPath, { mode: effectiveMode })
  // Opening the editor pushes, so one Back closes it and lands where it was
  // opened from. A selection move and the editor open are one navigation, so
  // they commit as one setState and one `syncUrl`, never two pushes with a
  // never-visited agent screen between. `urlMode: "replace"` is for restores.
  //
  // A terminal root selects its terminal rather than a session: the editor's
  // address rides on the target's hash, so the two must name the same thing.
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
  // The surface flag drops with the editor state, the same rule every
  // non-popstate clear follows (see `clearEditorStateSilently`): a standalone
  // shell kept up over a closed editor is the boot spinner forever. Unreachable
  // from the standalone UI today (its body hides the Close button), so this is
  // defense in depth.
  setState(
    withTheaterLayout({
      editorTarget: null,
      editorRoute: null,
      standaloneEditor: false,
      // Landing back on the pane restores whatever mode it remembers, which is
      // the other half of the suspend `openEditor` wrote.
      ...theaterResumePatch(),
    }),
  )
  // Closing is a move too (Esc, the Close button): the push-key drops its
  // editor bit, so this pushes the closed position like any other navigation
  // between two real places. The popstate path never comes through here (see
  // `syncEditorStateFromRoute`), so Back itself writes nothing.
  syncUrl(opts?.urlMode)
}

// EditorBody reports its active tab here on every change of mode/path, which
// is what keeps the URL naming the file actually on screen. Same push key
// before and after (the editor stays open), so `syncUrl` REPLACES: switching
// files inside the editor never piles up history entries. A report for a
// session whose editor is not open is dropped: a late effect from an
// unmounting body must not resurrect a closed editor's suffix.
//
// `view` is how the editor is looking at the newly active file. It is taken
// only on a MOVE to another file or mode: a report of the file the route
// already names keeps the route's view, which is what lets an address's view
// survive the editor mounting with its defaults. A spot still waiting to be
// gone to (`line`, `top`) never moves with it: it was about the other file.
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
  syncUrl()
}

// How the editor is looking at its active file changed by the person's hand
// (Preview, a language picked, a reopen in another encoding): written in place,
// a replace, since it is the same position. A report about a file the route no
// longer names is dropped.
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

// The arrival's cursor and scroll have been gone to, or cannot be (the file is
// showing a preview, or is binary): they leave the route and the address, and
// the rest of the view stays.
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

// --- Editor tabs: thin store wrappers over the pure reducer (lib/editorTabs.ts).
// Each mutates only `editorTabs[rootKey(root)]`, leaving every other root's
// tabs untouched. Components/dialogs call ONLY these, never the pure functions
// directly, so the store stays the single place that knows how to read/write
// the per-root slice.

export function editorTabsFor(root: EditorRoot): EditorTabsState {
  return state.editorTabs[rootKey(root)] ?? emptyTabsState()
}

// Skips `setState` when `next` is reference-equal to the session's current
// tabs state, which is what a reducer returns when nothing changed. `useDux()`
// is an unselective `useSyncExternalStore`, so every consumer re-renders on
// every `setState`, and a no-op dispatch on each keystroke would fan out a
// global re-render for nothing.
function setEditorTabsFor(
  root: EditorRoot,
  next: EditorTabsState,
  also: Partial<DuxState> = {},
): void {
  const key = rootKey(root)
  if (state.editorTabs[key] === next) return
  setState({ ...also, editorTabs: { ...state.editorTabs, [key]: next } })
  // A tab that no longer exists takes its cached draft with it (per-tab
  // discard confirmed, a deleted file closing its tabs, a rename collision),
  // whether or not an EditorBody is mounted at the time. And the unload
  // guard tracks the STORE dirty flags, which outlive the editor body: it
  // stays armed while the editor is closed over a dirty cached draft, and a
  // discard that clears the last flag disarms it.
  pruneRootDrafts(key, new Set(next.tabs.map((t) => t.id)))
  syncBeforeUnloadGuard(hasAnyDirtyTab(state.editorTabs))
}

// Open, activate or preview-replace a file in a session's tab list; the
// promotion rules live in `openFile` in `lib/editorTabs.ts`. `opts.mode` is an
// explicit mode intent and retargets an already-open tab; omit it for a plain
// activation, so re-clicking an open path never flips its diff view back.
export function editorOpenFile(
  root: EditorRoot,
  path: string,
  opts: { mode?: EditorViewMode; pin?: boolean } = {},
): void {
  // An image path never opens or retargets into diff mode (see openEditor's
  // comment); an undefined mode stays undefined so a plain activation keeps
  // its no-intent semantics.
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

// The mode a tab may actually open in. Two coercions, both to "file", and both
// because the alternative is a dead end rather than a view: an image has no
// text to diff, and a terminal root has no diff at all (see `rootHasDiff`).
function editorMode(
  root: EditorRoot,
  mode: EditorViewMode,
  path: string | null,
): EditorViewMode {
  if (!rootHasDiff(root)) return "file"
  return path !== null && isImagePreviewPath(path) ? "file" : mode
}

export function editorActivateTab(root: EditorRoot, tabId: string): void {
  const prev = editorTabsFor(root)
  const next = editorActivateTabPure(prev, tabId)
  // Pressing another open tab's pill brings a file to the front like an open.
  setEditorTabsFor(
    root,
    next,
    next.activeId !== prev.activeId
      ? { editorFileOpens: state.editorFileOpens + 1 }
      : {},
  )
}

// Promote a tab to permanent: double-click on the row/pill, or the tab's first
// edit (a dirty preview tab is promoted so an edit is never silently discarded
// by a later preview-replace).
export function editorPinTab(root: EditorRoot, tabId: string): void {
  setEditorTabsFor(root, editorPinTabPure(editorTabsFor(root), tabId))
}

// Mirrors the buffer's dirty state up to the store so the strip's dot and the
// close-confirm gating read from one place, without putting file contents in
// the global store (see lib/editorTabs.ts header comment).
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

// Unconditional close (post-confirm, or the tab was clean). Picks the next
// active tab via the VS Code right-then-left rule.
export function editorCloseTab(root: EditorRoot, tabId: string): void {
  setEditorTabsFor(root, editorCloseTabPure(editorTabsFor(root), tabId))
}

// Rename retarget: rewrite the path of the tab(s) affected by renaming a file
// or folder from `from` to `to`. See `lib/editorTabs.ts` `renameTabPaths` for
// the folder-prefix rewrite and the pre-existing-destination-tab collision
// close.
//
// The route moves in the same step when it names a file under `from`, its view
// with it: the editor's own reports would otherwise name the new path before
// the editor's per-path state (a picked language, a chosen encoding) had
// followed, and the view the address carried would be lost in between.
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

// Where `path` lands when `from` is renamed to `to`, a folder's contents
// included, or null when the rename does not touch it.
function renamedUnder(path: string, from: string, to: string): string | null {
  if (path === from) return to
  return path.startsWith(`${from}/`) ? to + path.slice(from.length) : null
}

// Close every tab under a deleted file or folder path. See
// `lib/editorTabs.ts` `closeTabsUnderPath`.
export function editorCloseTabsUnderPath(root: EditorRoot, path: string): void {
  setEditorTabsFor(root, editorCloseTabsUnderPathPure(editorTabsFor(root), path))
}

// Drop all of a root's editor tabs, because the thing it was rooted at is gone
// from the spine. See the `editorTabs` prune in `applyWorkspace`, which calls
// this for any key no longer present.
export function editorClearRoot(root: EditorRoot): void {
  clearEditorTabsForKey(rootKey(root))
}

// The same by raw key, for the prune, which is walking keys whose roots it can
// no longer reconstruct: the target they named is exactly what has vanished.
function clearEditorTabsForKey(key: string): void {
  clearRootDrafts(key)
  if (!(key in state.editorTabs)) return
  const next = { ...state.editorTabs }
  delete next[key]
  setState({ editorTabs: next })
  syncBeforeUnloadGuard(hasAnyDirtyTab(state.editorTabs))
}

// Open the dirty-tab close confirmation.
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

// Ask the server to delete an agent session. `deleteWorktree` opts into the
// destructive removal of the git worktree on disk (default off in the UI).
// `branches` is the dialog's two branch boxes, or `null` when it showed none,
// and `deleteFolder` its folder box, `null` when it showed none.
export function deleteSession(
  sessionId: string,
  deleteWorktree: boolean,
  branches: DeleteBranchAnswers | null = null,
  accepted: readonly string[] | null = null,
  deleteFolder: boolean | null = null,
): Promise<AttachedBlocker[] | null> {
  return guardedChange(
    sessionsApi.remove(sessionId, deleteWorktree, branches, accepted, deleteFolder),
    (e) => {
      // A 409 is a refusal (a tab is still launching, or a delete is already in
      // flight). The server already surfaces that message over the `/ws/events`
      // status stream, so don't toast it a second time. Mirrors
      // `toastCreateError`.
      if (e instanceof SessionsApiError && e.status === 409) return
      notifyError(
        e instanceof Error ? e.message : "Could not delete the session.",
      )
    },
  )
}

// Open the rename dialog for a session, pre-filling the current custom title
// (empty when none, so the placeholder shows the branch or folder name).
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

// Whether the agent being renamed has a branch its name can become. An agent
// the spine no longer has is treated as having one, the stricter reading.
function renameTargetBranchNamed(): boolean {
  const session = state.spine?.sessions.find((s) => s.id === state.renameTarget)
  return session ? supportsBranchGit(session.workspace) : true
}

export function setRenameDraft(raw: string): void {
  setState({ renameDraft: sanitizeAgentName(raw) })
}

export function setRenameBranch(renameBranch: boolean): void {
  setState({ renameBranch })
}

// Ask the server to rename an agent, and its git branch when `renameBranch`. An
// empty title clears the custom name. Resolves `true` on success, `false` (after
// toasting the server's refusal) on failure, so the dialog can stay open and keep
// what the user typed. A branch rename's outcome arrives later as a status.
export async function renameSession(
  sessionId: string,
  title: string,
  renameBranch = false,
): Promise<boolean> {
  try {
    await sessionsApi.patch(sessionId, { title, rename_branch: renameBranch })
    return true
  } catch (e) {
    notifyError(e instanceof Error ? e.message : "Could not rename the session.")
    return false
  }
}

// Submit the rename dialog, closing it only once the PATCH succeeds. On failure
// the dialog stays open (the error is toasted) so the user does not lose the name
// they typed and can retry or cancel.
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

// Open the attach-pull-request dialog for a session with an empty draft. It
// takes the Pull requests dialog's place rather than stacking over it, and
// gives it back when it closes, however it closes.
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

// Submit the attach dialog: fire the PUT and close immediately. The request is
// deferred server-side (202 + op id), so the outcome, the busy, the attached
// info or the lookup error, rides the status toast stream; only a synchronous
// HTTP refusal (gh unavailable, empty reference) is toasted here, matching the
// sibling deferred actions (e.g. deleteSession).
export function submitAttachPullRequest(): void {
  const id = state.attachPullRequestTarget
  if (!id) return
  const pr = state.attachPullRequestDraft.trim()
  if (!pr) return
  closeAttachPullRequest()
  sessionsApi.attachPullRequest(id, pr).catch((e) => {
    notifyError(
      e instanceof Error ? e.message : "Could not attach the pull request.",
    )
  })
}

export function openPullRequests(sessionId: string): void {
  setState({ pullRequestsTarget: sessionId })
}

export function closePullRequests(): void {
  setState({ pullRequestsTarget: null })
}

function toastPullRequestRefusal(fallback: string): (e: unknown) => void {
  return (e) => notifyError(e instanceof Error ? e.message : fallback)
}

// Flip `ui.hide_finished_pull_requests` for every agent.
export function toggleHideFinishedPullRequests(): void {
  configApi
    .toggleHideFinishedPullRequests()
    .catch(toastPullRequestRefusal("Could not change whether finished pull requests are hidden."))
}

// Hide a pull request dux found. Reversible from the dialog's Hidden section,
// so no confirm; the server's info status says where it went.
export function hidePullRequest(sessionId: string, pr: PrKeyView): void {
  sessionsApi
    .hidePullRequest(sessionId, pr)
    .catch(toastPullRequestRefusal("Could not hide the pull request."))
}

export function showPullRequest(sessionId: string, pr: PrKeyView): void {
  sessionsApi
    .showPullRequest(sessionId, pr)
    .catch(toastPullRequestRefusal("Could not show the pull request again."))
}

export function setPullRequestSort(
  sessionId: string,
  mode: "automatic" | "manual",
): void {
  sessionsApi
    .setPullRequestSort(sessionId, mode)
    .catch(toastPullRequestRefusal("Could not change how the pull requests are sorted."))
}

export function movePullRequest(
  sessionId: string,
  pr: PrKeyView,
  to: "top" | "up" | "down",
): void {
  sessionsApi
    .movePullRequest(sessionId, pr, to)
    .catch(toastPullRequestRefusal("Could not move the pull request."))
}

// Resolves whether the server took the order, so a drag shown ahead of the
// server can snap back when it did not.
export function reorderPullRequests(
  sessionId: string,
  order: PrKeyView[],
): Promise<boolean> {
  return sessionsApi.reorderPullRequests(sessionId, order).then(
    () => true,
    (e: unknown) => {
      toastPullRequestRefusal("Could not reorder the pull requests.")(e)
      return false
    },
  )
}

// Detach one pull request the user attached to a session. No confirm: nothing
// is destroyed and attaching it again is the way back, so a dialog would only
// be in the way. The server's info status rides the toast stream.
export function detachPullRequest(sessionId: string, pr: PrKeyView): void {
  sessionsApi.detachPullRequest(sessionId, pr).catch((e) => {
    notifyError(
      e instanceof Error ? e.message : "Could not detach the pull request.",
    )
  })
}

// Open the change-provider dialog for a session. The dialog pre-selects the
// session's current provider from the ViewModel.
export function openChangeProvider(sessionId: string): void {
  setState({ changeProviderTarget: sessionId })
}

export function closeChangeProvider(): void {
  setState({ changeProviderTarget: null })
}

// Whether `provider` is in the bootstrap document's configured provider list.
// The server re-validates, but checking first matters for the multi-field
// project PATCH, which is not atomic: a provider rejected mid-sequence would
// leave the rename and auto-reopen already committed. An empty list, before the
// bootstrap lands, treats every provider as unconfigured.
function providerIsConfigured(provider: string): boolean {
  return (state.bootstrap?.available_providers ?? []).includes(provider)
}

// The same refusal the server gives, so a pre-flight toast and a refused
// request read alike; the browser raises this one itself, so it chips the name.
function providerNotConfigured(provider: string): Prose {
  return prose`Provider ${chip(provider)} is not configured. Pick one of the configured providers.`
}

// Ask the server to swap which provider a session uses. The provider is validated
// against the configured list up front (the server re-validates), persisted for
// the next launch, with the outcome (swapped / already-uses-it / still-running)
// reported on the status stream. Resolves `true` on success, `false` (after
// toasting) on a rejected/invalid provider so the dialog can stay open.
export async function changeAgentProvider(
  sessionId: string,
  provider: string,
): Promise<boolean> {
  if (!providerIsConfigured(provider)) {
    notifyError(providerNotConfigured(provider))
    return false
  }
  try {
    await sessionsApi.patch(sessionId, { provider })
    return true
  } catch (e) {
    notifyError(e instanceof Error ? e.message : "Could not change the provider.")
    return false
  }
}

// Toggle a session's auto-reopen preference (PATCH `auto_reopen`). Shared by the
// desktop sidebar and the mobile session menu so the two surfaces never drift.
export function toggleSessionAutoReopen(
  sessionId: string,
  enabled: boolean,
): void {
  sessionsApi
    .patch(sessionId, { auto_reopen: enabled })
    .catch((e) =>
      notifyError(
        e instanceof Error ? e.message : "Could not update auto-reopen.",
      ),
    )
}

// Ask the server to reconnect (relaunch) an agent. `force` starts a fresh
// session with no resume args; the default resumes the prior conversation where
// the provider supports it. Once the server has gone ahead, `terminalEpoch` is
// bumped so the pane remounts and re-subscribes: the reconnect swaps in a new
// provider and the attached forwarder is dead, so even an already-focused pane
// must re-issue `subscribe`. A reconnect that was refused or failed swapped
// nothing, so the pane and what it shows stay as they are.
export function reconnectSession(
  sessionId: string,
  force: boolean,
  accepted: readonly string[] | null = null,
): Promise<AttachedBlocker[] | null> {
  let went = true
  const answer = guardedChange(
    sessionsApi.reconnect(sessionId, force, accepted),
    (e) => {
      went = false
      notifyError(
        e instanceof Error ? e.message : "Could not reconnect the session.",
      )
    },
  ).then((blockers) => {
    if (blockers === null && went) setState({ terminalEpoch: state.terminalEpoch + 1 })
    return blockers
  })
  // No latch: the reconnect dispatches a launch server-side, and dispatching is
  // what clears the tab's recorded failure, so the card cannot show for the
  // reconnect's own tab.
  const reconnectTarget = {
    kind: "agent" as const,
    sessionId,
    // Reconnect is a session-slot-tab operation, so focus the session-slot tab.
    tabId: slotTabIdFor(sessionId),
  }
  setState(
    withTheaterLayout({
      selectedTarget: reconnectTarget,
      selectedSessionId: sessionId,
      // This IS a selection commit, so it restores the pane's remembered mode
      // like every other one. Skipping it would leave the flag saying whatever the
      // previously focused pane said, and the URL would be written from that.
      ...theaterPatch(reconnectTarget),
    }),
  )
  // This focuses an agent like any other selection, so the URL has to say so
  // too: a position the address bar does not name is a position Back cannot
  // return to.
  syncUrl()
  return answer
}

export function openGlobalEnv(): void {
  setState({
    globalEnvOpen: true,
    globalEnvVersion: state.bootstrap?.global_env_version ?? null,
    globalEnvDraft: null,
    globalEnvConflict: null,
    globalEnvRejected: null,
    globalEnvSession: state.globalEnvSession + 1,
  })
}

export function closeGlobalEnv(): void {
  setState({ globalEnvOpen: false, globalEnvDraft: null, globalEnvConflict: null })
}

// The dialog's own sentence rather than the server's, which tells the user to
// make the edit again when the dialog has kept it.
const GLOBAL_ENV_SAVE_REFUSED =
  "The global environment changed after this dialog read it, so nothing was saved. Reload the environment shows it as it is now and drops your edits. Keep editing keeps them, but saving them is refused until you reload."

// The dialog closes as it saves; a save refused because the table changed since
// the dialog read it reopens the dialog with these edits and the refusal on it.
export function saveGlobalEnv(env: Record<string, string>): void {
  const version = state.globalEnvVersion
  const session = state.globalEnvSession
  configApi.persistGlobalEnv(env, version ?? undefined).catch((e) => {
    if (e instanceof SetChangedError) {
      if (state.globalEnvOpen && state.globalEnvSession !== session) {
        // The dialog was opened again since: leave that edit as it is.
        setState({
          globalEnvRejected: env,
          globalEnvConflict: earlierSaveRefused("global environment"),
        })
        return
      }
      setState({
        globalEnvOpen: true,
        globalEnvVersion: version,
        globalEnvDraft: env,
        globalEnvConflict: GLOBAL_ENV_SAVE_REFUSED,
        globalEnvEpoch: state.globalEnvEpoch + 1,
        globalEnvSession: state.globalEnvSession + 1,
      })
      return
    }
    notifyError(
      e instanceof Error ? e.message : "Could not save the global environment.",
    )
  })
}

/// Drop the refused edits and reseed the dialog from the server's table as
/// it is now.
export function reloadGlobalEnvDraft(): Promise<void> {
  return refetchBootstrap()
    .then((b) =>
      setState({
        globalEnvVersion: b.global_env_version ?? null,
        globalEnvDraft: null,
        globalEnvConflict: null,
        globalEnvRejected: null,
        globalEnvEpoch: state.globalEnvEpoch + 1,
      }),
    )
    .catch(() =>
      notifyError("Could not reload the global environment. Try again in a moment."),
    )
}

/// Close the refusal and keep the edits; the next save still meets the
/// changed table until the dialog reloads it.
export function dismissGlobalEnvConflict(): void {
  setState({ globalEnvConflict: null })
}

export function openProjectSettings(projectId: string): void {
  setState({ projectSettingsTarget: projectId })
}

export function closeProjectSettings(): void {
  setState({ projectSettingsTarget: null })
}

// Open the agent-scoped startup-command editor. The target is the SESSION id; the
// dialog resolves and edits that agent's PROJECT startup command (startup command
// is project-scoped; there is no per-agent startup command).
export function openAgentStartupCommand(sessionId: string): void {
  setState({ agentStartupCommandTarget: sessionId })
}

export function closeAgentStartupCommand(): void {
  setState({ agentStartupCommandTarget: null })
}

// Open the agent-scoped environment editor. The target is the SESSION id; the
// dialog resolves and edits that agent's PROJECT env (env is project-scoped; it
// applies to every agent and terminal in the project).
export function openAgentEnv(sessionId: string): void {
  setState({ agentEnvTarget: sessionId })
}

export function closeAgentEnv(): void {
  setState({ agentEnvTarget: null })
}

// Whether the viewer is still pointed at the (scope, id) a reply was issued for.
// Both halves matter: session ids and project ids live in separate namespaces,
// so an id alone could theoretically match across a scope switch and let a late
// agent-scope reply repopulate a project-scope viewer.
function startupLogsStillTargets(
  scope: StartupLogsScope,
  id: string,
): boolean {
  return state.startupLogsScope === scope && state.startupLogsTarget === id
}

// The REST pair for a scope. The two clients return the same shapes, which is
// what lets one viewer (and one set of store actions) serve both.
function startupLogsClient(scope: StartupLogsScope) {
  return scope === "project" ? projectsApi : sessionsApi
}

// Open the startup-command log viewer for `id` in `scope` and fetch its log
// files (with the newest file's contents pre-loaded). A reply is ignored once
// the viewer has closed or retargeted, so a late frame can't repopulate a stale
// viewer (the browse/attach-worktree precedent).
function loadStartupLogs(scope: StartupLogsScope, id: string): void {
  setState({
    startupLogsScope: scope,
    startupLogsTarget: id,
    startupLogsEntries: [],
    startupLogsSelected: null,
    startupLogsError: null,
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
        startupLogsLoading: false,
      })
    })
    .catch((e) => {
      if (!startupLogsStillTargets(scope, id)) return
      setState({
        startupLogsLoading: false,
        startupLogsError:
          e instanceof Error
            ? e.message
            : "Could not load the startup command logs.",
      })
    })
}

// Agent scope: one agent's runs, from the agent row's ⋯ menu.
export function openStartupLogs(sessionId: string): void {
  loadStartupLogs("agent", sessionId)
}

// Project scope: every run across every agent of the project, from the project
// row's ⋯ menu. The TUI reaches the same scope by running
// `read-startup-command-logs` with a project (not an agent) selected.
export function openProjectStartupLogs(projectId: string): void {
  loadStartupLogs("project", projectId)
}

// Switch the viewer to a different log file (fetches that file's contents from
// whichever scope is open).
export function selectStartupLog(name: string): void {
  const id = state.startupLogsTarget
  if (!id) return
  const scope = state.startupLogsScope
  setState({ startupLogsLoading: true, startupLogsError: null })
  startupLogsClient(scope)
    .startupLogContent(id, name)
    .then((res) => {
      if (!startupLogsStillTargets(scope, id)) return
      setState({ startupLogsSelected: res, startupLogsLoading: false })
    })
    .catch((e) => {
      if (!startupLogsStillTargets(scope, id)) return
      setState({
        startupLogsLoading: false,
        startupLogsError:
          e instanceof Error
            ? e.message
            : "Could not read the startup command log.",
      })
    })
}

export function closeStartupLogs(): void {
  setState({
    // Back to the default scope, so a closed viewer never leaves "project"
    // behind for a later agent-scope open to trip over.
    startupLogsScope: "agent",
    startupLogsTarget: null,
    startupLogsEntries: [],
    startupLogsSelected: null,
    startupLogsLoading: false,
    startupLogsError: null,
  })
}

// Re-run the agent's project startup command in its worktree (the TUI's
// `rerun-startup-command-on-agent`). The server runs it off-thread and reports
// busy/success/failure on the status stream; nothing to do here but fire the
// command and surface a transport/validation error if the request is rejected.
export function rerunStartupCommand(sessionId: string): void {
  sessionsApi
    .rerunStartupCommand(sessionId)
    .catch((e) =>
      notifyError(
        e instanceof Error
          ? e.message
          : "Could not rerun the startup command.",
      ),
    )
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

// The force-recreate confirmation ("Force recreate agent…" in the agent ⋯
// menus). Open/close only move the target; the dialog itself calls
// `reconnectSession(id, true)` on confirm.
export function openForceReconnect(sessionId: string): void {
  setState({ forceReconnectTarget: sessionId })
}

export function closeForceReconnect(): void {
  setState({ forceReconnectTarget: null })
}

// Browse a directory for the add-project picker over REST. A null path resolves
// the server's configured default start directory. The reply is ignored once the
// dialog has closed so a late response can't repopulate a closed picker.
/** Whether SOME folder picker is still open. The browse reply is dropped
 * otherwise, so a late response cannot repopulate a closed picker. Both
 * pickers share the slice, so both must be consulted. */
function browsingOpen(): boolean {
  return state.addProjectOpen || state.standaloneAgentPickerOpen
}

// Which browse is the latest one asked for. Both pickers share the one browse
// slice, so they share the counter: an answer lands only while it is still the
// latest, which is what keeps a slow earlier browse (the opening one, or one
// from a picker since closed and reopened) from moving the explorer back after
// a newer browse has answered, or from raising its failure over the new one.
let browseSeq = 0

/** Browse `path` into the shared slice. Resolves with the folder the explorer
 * landed in when THIS browse is the one that landed, and with null when it
 * failed, was replaced by a newer browse, or answered a picker since closed,
 * so a caller can act on the folder only once the explorer is really there. */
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
      notifyError(
        e instanceof Error ? e.message : "Could not browse the directory.",
      )
      return null
    })
}

// Which request for the standalone picker's project shortcuts is the latest,
// for the same reason: close and reopen must not let the first open's answer,
// or its failure toast, land on the second.
let shortcutsSeq = 0

/** Open the standalone-agent folder picker at the server's configured default
 * start directory. Deliberately no inspection, unlike the add-project picker:
 * a project must be a repository, while a standalone agent accepts whatever is
 * there, so there is nothing to check. */
export function openStandaloneAgentPicker(): void {
  setState({
    standaloneAgentPickerOpen: true,
    standaloneProjectShortcuts: null,
    browseLoading: true,
    browseEntries: [],
  })
  void runBrowse(null)
  // The project shortcuts above the explorer, built whole by the server. Asked
  // on every open, so a project added or an agent created since is reflected.
  // Only the latest request's answer lands, and only while the picker is open.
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
      // The explorer still works without them, so the picker stays open and
      // says what is missing. An empty list, not null: null is "on its way",
      // which the picker holds room for.
      setState({ standaloneProjectShortcuts: { caption: "", rows: [] } })
      notifyError(
        e instanceof Error
          ? `Could not list your projects as shortcuts: ${e.message}`
          : "Could not list your projects as shortcuts.",
      )
    })
}

export function closeStandaloneAgentPicker(): void {
  setState({ standaloneAgentPickerOpen: false })
}

/** Create a standalone agent in `folder`, with an optional display name.
 *
 * Every refusal (a relative path, a folder that already hosts one) is the
 * server's, shared with the terminal UI, so the two surfaces cannot answer
 * differently. */
export function createStandaloneAgent(folder: string, name: string, provider?: string): void {
  // The same auto-focus token every other creation path arms, scoped to "an
  // agent with no project" because that is what a standalone agent is. Without
  // it the agent lands in the sidebar and the URL stays where it was, which is
  // the one creation gesture that did not take the user to what it made.
  armCreateFocus({ kind: "standalone" })
  void sessionsApi
    .create({ kind: "standalone", folder, name, provider })
    .catch((e) =>
      notifyError(
        e instanceof Error
          ? e.message
          : "Could not create the standalone agent.",
      ),
    )
}

/** Create a standalone agent in a new folder the server creates for it, named
 * after the agent, in the standalone agents folder. A name whose folder is
 * already there is the server's refusal, said in a toast. */
export function createStandaloneAgentInNewFolder(name: string, provider?: string): void {
  armCreateFocus({ kind: "standalone" })
  void sessionsApi
    .create({ kind: "standalone_new_folder", name, provider })
    .catch((e) =>
      notifyError(
        e instanceof Error
          ? e.message
          : "Could not create the standalone agent.",
      ),
    )
}

export function openAddProject(): void {
  setState({
    addProjectOpen: true,
    addProjectIntent: "add",
    browseLoading: true,
    browseEntries: [],
  })
  // A null path tells the server to open at the configured default
  // (`defaults.start_directory`, resolved from the live config), not $HOME.
  void runBrowse(null)
}

// Open the same picker with the "init" intent (the "Initialize a
// repository" entry of the New dialog and the cog menu). The intent only changes a header hint;
// the primary-action ladder decides the real action from the inspection.
export function openAddProjectForInit(): void {
  setState({
    addProjectOpen: true,
    addProjectIntent: "init",
    browseLoading: true,
    browseEntries: [],
  })
  void runBrowse(null)
}

export function closeAddProject(): void {
  // Only this dialog's own flag: the standalone-agent picker is a separate
  // dialog with its own close (`closeStandaloneAgentPicker`), and the two are
  // never open at once.
  setState({
    addProjectOpen: false,
    addProjectIntent: "add",
    projectPathInspection: null,
  })
}

// The clone dialog's destination while the user has not typed one: the start
// folder plus the folder the address would clone into, or nothing until both
// are known. The hosts are the server's, so the folder is the one its clone
// reads out of the address; before the bootstrap document arrives (or from a
// server that does not send them) only github.com is GitHub's.
function defaultCloneDestination(url: string, startFolder: string | null): string {
  const name = cloneDirName(url, state.bootstrap?.github_hosts ?? GITHUB_COM_ONLY)
  if (startFolder === null || name === null) return ""
  return `${startFolder.replace(/\/+$/, "")}/${name}`
}

// Counters behind the clone dialog's replies: each opening of the dialog, each
// pet-name request and each submit gets the next number, and a reply acts only
// while its number is still the current one.
let cloneOpenSeq = 0
let cloneNameRequestSeq = 0
let cloneSubmitSeq = 0
// Each look at the folder in pull-request mode gets the next number, so a
// reply about a folder the user has since changed (or about a closed dialog)
// acts on nothing.
let cloneCheckSeq = 0
// The check a button press is waiting on, or null when none is: while it is
// out, an edit cancels the press; once the request is sent, nothing does.
let submitCheckSeq: number | null = null

// What a press that did not go ahead leaves on the form: the press is over,
// so the button is free again.
function cancelSubmitCheck(): Partial<CloneProjectForm> {
  if (submitCheckSeq === null) return {}
  cloneCheckSeq++
  submitCheckSeq = null
  return { submitting: false }
}

// What the form held when a pull request clone was sent.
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

// The pull request clones this tab started and has not yet heard the end of.
// A question found after the clone (or before it, by the worker) arrives on a
// status of its own, so it is matched on the pull request it names. An entry
// is registered before the request goes out, so an answer that beats the reply
// is not lost, and it goes when its answer arrives; the age bound is only for
// the ones that never get one.
const pendingPrClones = new Map<number, { snapshot: PrCloneSnapshot; opId: string | null; at: number }>()
let pendingPrCloneSeq = 0
const PENDING_PR_CLONE_MS = 2 * 60 * 60 * 1000

// Write the form, refreshing the destination the address chooses. A change the
// user made is the answer to a refusal, so it retires the refusal's sentence; a
// reply landing in the background (the start folder, a pet name) is not, and
// leaves it on screen.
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

// The dialog as opening `openId` left it, or null once it closed or reopened.
function cloneFormFor(openId: number): CloneProjectForm | null {
  const form = state.cloneProject
  return form?.openId === openId ? form : null
}

/** What the reference dialog hands the clone dialog when it offers a pull
 * request's repository. */
export interface ClonePullRequestInit {
  reference: string
  repository: string
  incompleteSummary: string | null
  hasProjects: boolean
  name: string
  offer: PullRequestCloneOffer
  /** Reopening a clone the server refused for want of an answer: the folder
   * as it was, what it held, and the question to put. */
  reopened?: {
    path: string
    folder: "free" | "checkout"
    asked: ReviewCopyOutlook
  }
}

export function openCloneProject(pull?: ClonePullRequestInit): void {
  // A pull request's agent is named after its branch, never a pet name: the
  // branch is what the pull request's head is fetched into.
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
            // The question the server put, for the name it was put for.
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
  // A reopened form has its folder already, and its question is the server's.
  if (reopened) return
  // The destination defaults into the server's configured start folder. A
  // failed read leaves it unknown and the destination to be typed, which the
  // server checks like any other, so there is nothing to toast.
  browseApi
    .browse(null)
    .then((res) => {
      if (cloneFormFor(openId)?.startFolder === null) {
        patchCloneProject({ startFolder: res.path }, false)
        // Late news about the default must not disturb a folder the user has
        // chosen or a press already out.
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
  // A check already out was about the old folder, and so is a tick and any
  // answer the old folder gave: the review-copy answer is the folder's, so it
  // goes back to the offer's. The next press checks this one.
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

// Keep the dialog's reference and open the picker over every project, the way
// the reference dialog's own link does.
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
  // The tick answers the question for the name it was given beside; another
  // name asks again.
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
  // Whether such a name needs a review copy is the server's to say.
  if (pr && looksLikeReviewCopy(pr, name) && !form.submitting) lookAtCloneFolder(form.openId)
}

// The pet-name preview for the clone dialog. Only the latest request's reply
// is shown, and only in the opening that asked while the box is still checked;
// a failure stops the spinner so a name can be typed by hand.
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

// Ask the server to clone the address into the destination and start the agent.
// The token is armed before the request; a refusal disarms it and keeps the
// dialog open with the sentence, and the 202 closes the dialog and hands the
// token the operation whose record names the agent. Each reply acts only on
// the dialog opening and the token this submit made: the dialog may have been
// closed, reopened and submitted again while it was on the way.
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

// Look at the folder for the name as it stands, without a press behind it: when
// the dialog opens, and when the name becomes one that may need a review copy.
// A refusal shows as the dialog's own error.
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
      patchCloneProject({ error: errorText(e, "Could not check the folder.") }, false)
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
  return e instanceof Error ? e.message : fallback
}

// The button press in pull-request mode: look at the folder again, and send
// only when it holds what the dialog said it did. A different answer (a folder
// that became a checkout, a review-copy question that changed) is shown and
// waits for another press, so the user agrees to what will actually happen.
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
      // Whatever the form says now is what goes, under the same rules the
      // press was held to.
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
        { submitting: false, error: errorText(e, "Could not check the folder.") },
        false,
      )
    })
}

// A press may go ahead only with a usable name, a folder, and no review-copy
// question still unanswered.
function pressCanGoAhead(form: CloneProjectForm, pr: CloneProjectPr): boolean {
  const name = form.name.trim()
  return (
    name !== "" &&
    isValidAgentName(name) &&
    form.path.trim() !== "" &&
    !reviewCopyBlocksSubmit(pr, name)
  )
}

// Send the clone. The token is armed before the request; a refusal disarms it
// and keeps the dialog open with the sentence, and the 202 closes the dialog
// and hands the token the operation whose record names the agent. Each reply
// acts only on the dialog opening and the token this submit made: the dialog
// may have been closed, reopened and submitted again while it was on the way.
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
      const opId = (accepted as AcceptedOperation | undefined)?.op_id ?? null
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
      if (registered !== null) pendingPrClones.delete(registered)
      if (cloneFocusFor(request)) setState({ pendingCreateFocus: null })
      const current = cloneFormFor(openId)
      if (!current) return
      setState({
        cloneProject: {
          ...current,
          submitting: false,
          error: e instanceof Error ? e.message : "Could not start the clone.",
        },
      })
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

/** Send the open picker's explorer to `path`. The promise answers what
 * `runBrowse` answers: the folder landed in, or null when this browse was not
 * the one that landed. */
export function browseDir(path: string | null): Promise<string | null> {
  // Navigating away abandons any pending/resolved branch inspection so a late
  // reply for the old selection can't resurface in the new directory.
  setState({ browseLoading: true, projectPathInspection: null })
  return runBrowse(path)
}

// Fire the branch pre-flight for a selected git repo, mirroring the TUI's
// `add_project`, which inspects the current branch before adding. The reply
// fills `projectPathInspection` when it lands; the dialog shows
// a warning step when it carries one. Runs in the click handler that selects the
// repo, never an effect, like `openAttachWorktree` kicks off its listing.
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
  // Resolve over REST. Ignore a stale reply whose path no longer matches the pending inspection (the
  // user picked a different repo, or the dialog closed) so a late frame can never
  // repopulate a closed/changed selection.
  projectsApi
    .inspectPath(path)
    .then((res) => {
      if (state.projectPathInspection?.path !== path) return
      setState({
        projectPathInspection: {
          path,
          // Treat a missing kind as "repo" (the same version-skew stance as
          // `has_commits !== false` below): an older backend never blocks or
          // offers init, it just behaves as before.
          kind: res.kind ?? "repo",
          repoRoot: res.repo_root ?? null,
          gitignoreCandidates: res.gitignore_candidates ?? [],
          currentBranch: res.current_branch,
          warning: res.warning,
          // Treat a missing/non-false value as "has commits" so an older
          // backend that predates this field (version skew: rolled-back server
          // + cached newer bundle) never wrongly flags every repo as unborn.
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
          error: e instanceof Error ? e.message : "Could not inspect the path.",
          loading: false,
        },
      })
    })
}

export function addProject(path: string, name: string): void {
  projectsApi
    .create({ path, name })
    .catch(toastAddProjectError)
}

// Check out the repo's default branch first, then add it; the TUI's
// "Check Out & Add" path. Only offered for the Known warning (the server
// re-validates and rejects otherwise). The switch + add run server-side through
// the worker chain; the status stream reports the outcome.
export function addProjectCheckoutDefault(path: string, name: string): void {
  projectsApi
    .create({ path, name, checkout_default: true })
    .catch(toastAddProjectError)
}

// Birth an unborn repo (fresh `git init`, no commits) with an empty initial
// commit, then add it; the server creates the commit before registering so the
// repo can back worktrees. Offered when inspect reports `hasCommits: false`.
export function addProjectCreateInitialCommit(path: string, name: string): void {
  projectsApi
    .create({ path, name, create_initial_commit: true })
    .catch(toastAddProjectError)
}

// Adopt a plain (non-repo) folder: the server runs `git init`, seeds a starter
// .gitignore, creates an empty initial commit, then registers the project.
// Offered when inspect reports `kind: "plain"`. Fire-and-forget like the other
// add variants; the keyed status stream reports the outcome.
export function initProject(path: string, name: string): void {
  projectsApi
    .create({ path, name, init_repo: true })
    .catch(toastAddProjectError)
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
    notifyError(e instanceof Error ? e.message : "Could not remove the project."),
  )
}

export function openDeleteProject(projectId: string): void {
  setState({ deleteProjectTarget: projectId })
}

export function closeDeleteProject(): void {
  setState({ deleteProjectTarget: null })
}

// The destructive cascade: removes the project, its agents, AND their worktrees
// from disk, where `removeProject` keeps the worktrees. The keyed status stream
// reports the outcome.
export function deleteProject(
  projectId: string,
  accepted: readonly string[] | null = null,
): Promise<AttachedBlocker[] | null> {
  return guardedChange(projectsApi.deleteWithWorktrees(projectId, accepted), (e) =>
    notifyError(e instanceof Error ? e.message : "Could not delete the project."),
  )
}

// Update a project's settings (provider / auto-reopen / startup-command / env)
// in one tri-state PATCH. The caller includes only the fields that changed; an
// omitted field is left untouched, `null` clears it. `subject` names what the
// calling dialog edits, for the nothing-to-save sentence.
//
// Every outcome is said here, because the engine raises no status for a project
// settings change and the dialog closing is not proof that anything was saved:
// success names what was saved, an empty patch says nothing changed (the state
// already held), and a refusal keeps its error.
export async function updateProjectSettings(
  projectId: string,
  patch: PatchProjectBody,
  subject: ProjectSettingsSubject = "settings",
): Promise<boolean> {
  const projectName =
    state.spine?.projects.find((p) => p.id === projectId)?.name ?? projectId
  // Empty patch (nothing changed) is a successful no-op, let the dialog close.
  if (Object.keys(patch).length === 0) {
    notifyInfo(projectSettingsUnchanged(projectName, subject))
    return true
  }
  // Validate a provider SET (a non-null provider) up front: the PATCH dispatches
  // its fields as independent wire sub-commands with no rollback, so a provider the
  // server rejects mid-sequence would leave the earlier fields already committed.
  // Catching it here (and the backend's matching up-front check) keeps a bad
  // provider from partially applying. `null` clears the provider and needs no check.
  if (
    patch.provider != null &&
    !providerIsConfigured(patch.provider)
  ) {
    notifyError(providerNotConfigured(patch.provider))
    return false
  }
  try {
    await projectsApi.patch(projectId, patch)
    notifySuccess(projectSettingsSaved(projectName, patch))
    return true
  } catch (e) {
    // Sticky (weighed): a 500 is the one answer that means a field reached
    // the session database but not config.toml, so it can quietly revert the
    // next time dux starts, and fixing that means editing config.toml, outside
    // anything the toast can offer. Every other refusal names what it saved
    // and what it did not, and the dialog shows the settings as they now
    // stand, so it is not sticky.
    const halfSaved = e instanceof ProjectsApiError && e.status === 500
    notifyError(
      e instanceof Error ? e.message : "Could not update project settings.",
      { sticky: halfSaved },
    )
    return false
  }
}

// Refresh a project's source checkout from remote (the TUI's
// `refresh_selected_project`). The server resolves the project, runs the pull
// against its source checkout, and reports busy/success/failure on the status
// stream; nothing to do here but fire the command.
export function pullProject(projectId: string): void {
  projectsApi
    .pull(projectId)
    .catch((e) => notifyError(e instanceof Error ? e.message : "pull failed"))
}

// Open the confirm dialog for switching a project's source checkout back to its
// default branch. The actual git work happens server-side after the user
// confirms (the checkout moves HEAD, so it is gated behind a confirmation the
// TUI's deliberate palette action does not need).
export function openCheckoutDefaultBranch(projectId: string): void {
  setState({ checkoutDefaultBranchTarget: projectId })
}

export function closeCheckoutDefaultBranch(): void {
  setState({ checkoutDefaultBranchTarget: null })
}

// Tell the server to inspect and check out the project's default branch. The
// server reports the outcome (switched / already on it / can't determine) on
// the command result, so there is nothing to do here but fire the command.
export function checkoutDefaultBranch(projectId: string): void {
  projectsApi
    .checkoutDefault(projectId)
    .catch((e) =>
      notifyError(e instanceof Error ? e.message : "checkout failed")
    )
}

// Open the "Change base branch" picker for a project and request its branch
// listing at once, from the click handler that opens it (never an effect), the
// way `openAttachWorktree` requests its listing. The server fetches origin
// first, bounded, so the reply can take a few seconds; the dialog shows that
// it is loading until then.
// Bumped on every open, so a reply is kept only by the open that asked for it:
// the target id alone cannot tell a second open of the same project from the
// first.
let changeBaseBranchOpenToken = 0

export function openChangeBaseBranch(projectId: string): void {
  const token = ++changeBaseBranchOpenToken
  // Only this open's own reply, and only while it is still the open one.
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
      // A reply for a dialog that closed, was reopened, or moved to another
      // project is somebody else's answer.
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
      // Said inside the dialog, which is where the user is looking, rather
      // than in a toast behind it.
      setState({
        changeBaseBranchListing: {
          kind: "failed",
          message:
            e instanceof Error ? e.message : "Could not list the branches.",
        },
      })
    })
}

export function closeChangeBaseBranch(): void {
  // A reply still in flight belongs to the open that just ended.
  changeBaseBranchOpenToken++
  setState({
    changeBaseBranchTarget: null,
    changeBaseBranchListing: { kind: "loading" },
  })
}

// Switch the project folder to `branch` and make it the base new agents start
// from. The server answers at once and reports the outcome (busy, then the
// checkout's success or a sticky failure) on the status stream, so only a
// refusal needs a toast of dux's own.
export function changeBaseBranch(projectId: string, branch: string): void {
  projectsApi
    .changeBaseBranch(projectId, branch)
    .catch((e) =>
      notifyError(
        e instanceof Error ? e.message : "Could not change the base branch.",
      ),
    )
}

export function openProjects(): void {
  setState({ projectsDialogOpen: true })
}

export function closeProjects(): void {
  setState({ projectsDialogOpen: false })
}

// Open the attach-worktree dialog for a project and immediately request its
// managed-worktree listing (the server classifies in spawn_blocking). The
// listing reply fills `attachWorktreeEntries` when it lands. Runs in
// the click handler that opens the dialog, never an effect, mirroring how
// `openAddProject` kicks off its browse.
export function openAttachWorktree(
  projectId: string,
  fromPicker = false,
): void {
  setState({
    attachWorktreeTarget: projectId,
    attachWorktreeEntries: [],
    attachWorktreeLeftovers: [],
    attachWorktreeLoading: true,
    attachWorktreeFromPicker: fromPicker,
  })
  loadProjectWorktrees(projectId)
}

// Fetch the managed-worktree listing over REST. Ignore a stale reply if
// the dialog closed (or switched projects) before it arrived. Shared by the
// opener and by the post-delete refresh so the list can never drift from what
// the server would answer.
function loadProjectWorktrees(projectId: string): void {
  projectsApi
    .worktrees(projectId)
    .then((res) => {
      if (state.attachWorktreeTarget !== projectId) return
      setState({
        attachWorktreeEntries: res.entries,
        attachWorktreeLeftovers: (res.leftovers ?? []).map(normalizeLeftover),
        attachWorktreeLoading: false,
      })
    })
    .catch((e) => {
      if (state.attachWorktreeTarget !== projectId) return
      setState({
        attachWorktreeEntries: [],
        attachWorktreeLeftovers: [],
        attachWorktreeLoading: false,
      })
      notifyError(
        e instanceof Error ? e.message : "Could not list the worktrees.",
      )
    })
}

// Fetch the per-project managed-worktree counts for the project picker's row
// labels. Never toasts: an unavailable count degrades to no label at all, which
// is strictly better than a scary error for a decoration.
export function loadProjectWorktreeCounts(): void {
  projectsApi
    .worktreeCounts()
    .then((res) => setState({ projectWorktreeCounts: res.counts }))
    .catch(() => setState({ projectWorktreeCounts: null }))
}

// Arm the delete confirmation for one worktree. Only ever called from an
// ADOPTABLE row: an attached worktree has no delete action, because removing it
// from under a live agent leaves a broken session and deleting the agent is the
// supported route. The server refuses it too.
export function openDeleteWorktree(
  projectId: string,
  entry: ProjectWorktreeEntryView,
): void {
  setState({ deleteWorktreeTarget: { projectId, entry } })
}

export function closeDeleteWorktree(): void {
  setState({ deleteWorktreeTarget: null })
}

// Remove one managed worktree from disk, then reload the listing so the row
// disappears (and so a refusal the client did not predict shows up as the
// server's answer rather than a stale row).
export function deleteProjectWorktree(
  projectId: string,
  worktreePath: string,
  deleteBranch: boolean,
): void {
  projectsApi
    .deleteWorktree(projectId, worktreePath, deleteBranch)
    .then((reply) => {
      // The report comes from the SERVER'S answer, never from `deleteBranch`:
      // that flag is what was asked for, and `git branch -D` refuses a branch
      // that is still checked out somewhere. See lib/worktreeDelete.ts.
      const report = worktreeDeleteReport(worktreePath, reply)
      notify(report.tone, report.message, { sticky: report.sticky })
      if (state.attachWorktreeTarget === projectId) {
        loadProjectWorktrees(projectId)
      }
      loadProjectWorktreeCounts()
    })
    .catch((e) =>
      notifyError(
        e instanceof Error ? e.message : "Could not remove the worktree.",
      ),
    )
}

// Arm the delete confirmation for one left-over folder. Only ever called from
// a row with nothing using the folder; the server refuses one in use too.
export function openDeleteLeftover(
  projectId: string,
  folder: LeftoverFolderView,
): void {
  setState({ deleteLeftoverTarget: { projectId, folder } })
}

export function closeDeleteLeftover(): void {
  setState({ deleteLeftoverTarget: null })
}

// Delete one left-over folder, and the kept branches in `deleteBranches` with
// it, then reload the listing so the row reflects the server's answer. A
// refusal is a 200 like any other decided outcome, so it arrives here as a
// warning rather than as an error. See lib/worktreeDelete.ts for the tone, and
// for why no outcome is sticky.
export function deleteLeftoverFolder(
  projectId: string,
  path: string,
  deleteBranches: string[],
): void {
  projectsApi
    .deleteLeftoverFolder(projectId, path, deleteBranches)
    .then((reply) => {
      const report = leftoverDeleteReport(reply)
      notify(report.tone, report.message)
      if (state.attachWorktreeTarget === projectId) {
        loadProjectWorktrees(projectId)
      }
      loadProjectWorktreeCounts()
    })
    .catch((e) =>
      notifyError(
        e instanceof Error && e.message
          ? e.message
          : "Could not delete the left-over folder.",
      ),
    )
}

export function closeAttachWorktree(): void {
  setState({
    attachWorktreeTarget: null,
    attachWorktreeEntries: [],
    attachWorktreeLeftovers: [],
    attachWorktreeLoading: false,
    attachWorktreeFromPicker: false,
    deleteWorktreeTarget: null,
    deleteLeftoverTarget: null,
  })
}

// Ask the server to adopt a managed worktree as a new agent. The server
// re-validates the path against a fresh classification (never trusting this
// list) and validates `name` as a display name, then dispatches the create
// worker; the outcome (busy/success/failure) arrives on the status stream.
export function attachWorktree(
  projectId: string,
  worktreePath: string,
  name: string,
): void {
  armCreateFocus({ kind: "project", projectId })
  sessionsApi
    .create({ kind: "from_worktree", project_id: projectId, worktree_path: worktreePath, name })
    .catch((e) => toastCreateError(e, "Could not attach the worktree."))
}

// Open the new-agent dialog. The checkbox starts checked when
// `randomize_agent_names_by_default` is set (mirroring the TUI prompt, which
// pre-checks when opened with no initial name); in that case we request a name
// right away so the input previews it. This runs in the click handler that opens
// the dialog, never an effect, so there is no set-state-in-effect.
export function openCreateAgent(projectId: string): void {
  openNameDialog({ kind: "new", projectId })
}

// Open the name dialog in fork mode for an existing session. Reuses the exact
// new-agent UX (sanitized input, pet-name checkbox, generated-name plumbing);
// only the dispatch target differs. Unlike create, a fork REQUIRES a name (the
// server rejects an empty fork), so the dialog's Fork button is disabled while
// the input is empty.
export function openForkAgent(sessionId: string): void {
  openNameDialog({ kind: "fork", sessionId })
}

// Open the name dialog in "from PR" mode.
//
// `projectId` is the project-first shape, opened from a project's own menu.
// `null` is the reference-first shape, opened from the global command: no
// project is chosen or asked for, and the reference decides where it lands.
export function openCreateAgentFromPr(projectId: string | null): void {
  openNameDialog({ kind: "pr", projectId })
}

// Request a fresh pet name over REST. The generated name is stashed as well as
// filled, so a later uncheck can tell it from one the user typed. A reply that
// lands after the dialog closed or the box was unchecked is ignored, and a
// failure stops the spinner so a name can be typed by hand.
function requestAgentName(): void {
  browseApi
    .agentName()
    .then((res) => {
      if (state.createAgentTarget !== null && state.createAgentRandomize) {
        setState({
          createAgentDraft: res.name,
          createAgentGeneratedName: res.name,
          createAgentNamePending: false,
          // This fill replaces the name too, so it retires an in-flight
          // resolve for the same reason typing one does.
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

// Shared opener for every mode of the name dialog. Pre-checks randomize and
// requests a name at once so the input previews it, except in PR mode, where a
// pet name would become the branch the PR head is fetched into. Runs in the
// click handler rather than an effect, so there is no set-state-in-effect.
function openNameDialog(target: CreateAgentTarget): void {
  const randomize =
    target.kind !== "pr" &&
    (state.bootstrap?.randomize_agent_names_by_default ?? false)
  setState({
    createAgentTarget: target,
    createAgentDraft: "",
    createAgentRandomize: randomize,
    // Seeded from the config default; older servers omit the field, so fall
    // back to true (the server-side default). Only "new" mode surfaces it.
    createAgentCopyChanges:
      state.bootstrap?.copy_uncommitted_changes_by_default ?? true,
    createAgentGeneratedName: null,
    createAgentNamePending: randomize,
    // A reference typed before a trip through the project picker travels back
    // into the field, so choosing a project never costs the user their text.
    createAgentPrInput:
      target.kind === "pr" ? (state.pendingPrReference ?? "") : "",
    createAgentPrResolving: false,
    createAgentSubmitting: false,
    createAgentPrError: null,
    // Retargeting the dialog retires whatever resolve was out for the previous
    // one: its answer is about a question this dialog is no longer asking.
    createAgentPrRequestId: null,
    pendingPrReference: null,
  })
  if (randomize) requestAgentName()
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
    createAgentPrError: null,
    createAgentReviewCopy: null,
    // Closing retires the resolve. The reply cannot be recalled, so it has to
    // land on nothing when it arrives.
    createAgentPrRequestId: null,
  })
}

// Park a typed pull-request reference so the next PR dialog opens with it
// already in the field. Used by the secondary "or choose an existing project"
// action and by the resolution branches that hand over to the picker.
export function setPendingPrReference(reference: string | null): void {
  setState({ pendingPrReference: reference })
}

// Editing either field retires the active resolve generation so its response
// cannot create an agent from stale submitted text. Return the cancellation
// patch for the caller to fold into the same state write.
function retireInFlightPrResolve(): Partial<DuxState> {
  if (state.createAgentPrRequestId === null) return {}
  return { createAgentPrRequestId: null, createAgentPrResolving: false }
}

// Update the PR-reference field. Free text; unlike the agent name, this is NOT
// sanitized (a PR URL contains slashes, colons, etc.); the server parses it.
export function setCreateAgentPrInput(raw: string): void {
  // Editing the field retires its refusal: the user is answering it.
  setState({
    createAgentPrInput: raw,
    createAgentPrError: null,
    ...retireInFlightPrResolve(),
  })
}

// Update the input as the user types, sanitizing live (space -> dash, drop
// disallowed chars, etc.) exactly like the TUI char map. Editing away from the
// generated name clears the remembered name so a later uncheck keeps the edits.
export function setCreateAgentDraft(raw: string): void {
  const draft = sanitizeAgentName(raw)
  const generated = generatedNameAfterEdit(draft, state.createAgentGeneratedName)
  setState({
    createAgentDraft: draft,
    createAgentGeneratedName: generated,
    ...retireInFlightPrResolve(),
  })
}

// Toggle the "Copy uncommitted changes from the project checkout" checkbox.
export function toggleCreateAgentCopyChanges(): void {
  setState({ createAgentCopyChanges: !state.createAgentCopyChanges })
}

// Toggle the "Use randomized pet name" checkbox with the TUI's exact semantics:
//   ON  -> request a fresh name (the reply fills the input).
//   OFF -> clear the input ONLY if it still equals the generated name; otherwise
//          keep the user's edits. Either way, forget the generated name.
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
      // Unchecking abandons any in-flight request; its reply is dropped
      // (randomize is false by then), so stop the spinner now.
      createAgentNamePending: false,
      ...retireInFlightPrResolve(),
    })
  }
}

// Toast a REST error unless the `/ws/events` status stream is already carrying
// the same message to this connection, in which case toasting here would say it
// twice. Each caller passes the codes ITS route actually answers that way, so a
// route never suppresses a code it cannot produce.
function toastUnlessOnTheStatusStream(
  e: unknown,
  status: number | undefined,
  suppressed: readonly number[],
  fallback: string,
): void {
  if (status !== undefined && suppressed.includes(status)) return
  notifyError(e instanceof Error ? e.message : fallback)
}

// The session create suppresses two: 409, the engine's in-flight guard, and
// 422, an operation that was dispatched and failed (the reply body is that
// failure's own final).
function toastCreateError(e: unknown, fallback: string): void {
  const status = e instanceof SessionsApiError ? e.status : undefined
  toastUnlessOnTheStatusStream(e, status, [409, 422], fallback)
}

// The project add's four entry points suppress 422 alone: the add route has no
// 409 of its own, so listing one would be suppressing a code it never answers.
function toastAddProjectError(e: unknown): void {
  const status = e instanceof ProjectsApiError ? e.status : undefined
  toastUnlessOnTheStatusStream(e, status, [422], "Could not add the project.")
}

// Ask the server to create a new agent in a project. An empty name lets the
// server auto-generate a branch name (the equivalent outcome to the TUI's
// generate-a-pet-name path). With the checkbox checked the input is effectively
// never empty, so the empty path is the unchecked-and-blank case.
export function createAgent(
  projectId: string,
  name: string,
  copyUncommittedChanges?: boolean,
  useExistingBranch?: boolean,
): void {
  sessionsApi
    .create({
      kind: "new",
      project_id: projectId,
      name,
      copy_uncommitted_changes: copyUncommittedChanges,
      use_existing_branch: useExistingBranch,
    })
    .catch((e) => {
      // The server refused an unconfirmed existing-branch attach: open the
      // confirmation instead of toasting, so the user can consent (or cancel)
      // rather than silently adopting that branch's history.
      const conflict = existingBranchConflict(e)
      if (conflict) {
        setState({
          existingBranchTarget: {
            projectId,
            name,
            copyChanges: copyUncommittedChanges,
            location: conflict.location,
          },
        })
        return
      }
      toastCreateError(e, "Could not create the agent.")
    })
}

/** Confirm the pending existing-branch attach: re-create with the flag set. */
export function confirmCreateWithExistingBranch(): void {
  const target = state.existingBranchTarget
  if (!target) return
  setState({ existingBranchTarget: null })
  // The form it was asked over is done with: the create goes ahead.
  if (state.createAgentTarget?.kind === "new") closeCreateAgent()
  createAgent(target.projectId, target.name, target.copyChanges, true)
}

// The New agent form's own create, followed as an operation so the server's
// first answer comes back before the agent exists: the form closes once the
// create has started, and stays, with what was typed, when the name is an
// existing branch's and the question goes up over it.
//
// The create still out, if any. A create the server has not answered within
// `[server] new_agent_request_timeout_seconds` frees the form and is
// forgotten: its late answer opens no question and closes nothing. The wait
// bounds that first answer, not the creation, which runs on as an operation
// once started.
let newAgentCreate: object | null = null
// Numbers the creates sent with no name, which have nothing else to key on.
let unnamedNewAgentCreates = 0

function submitNewAgent(projectId: string, name: string, copyChanges: boolean): void {
  // One create at a time: a second press before the first is answered would
  // send the same create again.
  if (state.createAgentSubmitting) return
  const form = state.createAgentTarget
  const stillOpen = () => state.createAgentTarget === form
  const create = {}
  newAgentCreate = create
  const answered = () => {
    clearTimeout(deadline)
    if (newAgentCreate !== create) return false
    newAgentCreate = null
    return true
  }
  setState({ createAgentSubmitting: true })
  // One toast per agent asked for: the deadline's warning, and whatever the
  // late answer then says in its place.
  const toastId =
    name === ""
      ? `new-agent-create:${projectId}:#${String(++unnamedNewAgentCreates)}`
      : `new-agent-create:${projectId}:${name}`
  const wait = newAgentRequestTimeoutMs()
  const deadline = setTimeout(() => {
    if (newAgentCreate !== create) return
    newAgentCreate = null
    if (stillOpen()) setState({ createAgentSubmitting: false })
    const agent = name === "" ? prose`the agent` : prose`the agent ${chip(name)}`
    // Not sticky: nothing is lost (the form keeps what was typed) and the list
    // is where the outcome shows, whatever the toast's window.
    notifyWarning(
      prose`The server has not answered the request to create ${agent} after ${String(Math.round(wait / 1000))} seconds. The agent may still appear in the list, so look there before creating it again.`,
      { id: toastId },
    )
  }, wait)
  sessionsApi
    .createFollowed({
      kind: "new",
      project_id: projectId,
      name,
      copy_uncommitted_changes: copyChanges,
    })
    .then(
      () => {
        if (answered() && stillOpen()) closeCreateAgent()
      },
      (e) => {
        const current = answered()
        const conflict = existingBranchConflict(e)
        if (!current) {
          toastForgottenCreateAnswer(name, e, conflict, toastId)
          return
        }
        if (conflict) {
          setState({
            ...(stillOpen() ? { createAgentSubmitting: false } : {}),
            existingBranchTarget: {
              projectId,
              name,
              copyChanges,
              location: conflict.location,
            },
          })
          return
        }
        if (stillOpen()) closeCreateAgent()
        toastCreateError(e, "Could not create the agent.")
      },
    )
}

// The failed answer to a create the form no longer waits for (another create
// replaced it, or its deadline passed) opens no question and closes nothing,
// so this toast is the only word the user gets of how it ended.
function toastForgottenCreateAnswer(
  name: string,
  e: unknown,
  conflict: ExistingBranchConflict | null,
  id: string,
): void {
  if (conflict) {
    notifyError(
      prose`The agent ${chip(conflict.name)} was not created, because a branch of that name already exists. Creating it again from New agent will offer to attach to that branch.`,
      { id },
    )
    return
  }
  const status = e instanceof SessionsApiError ? e.status : undefined
  // The status stream already says these to this connection, so the deadline's
  // warning, no longer true, goes rather than sitting beside it.
  if (status === 409 || status === 422) {
    dismissNotification(id)
    return
  }
  const lower = name === "" ? prose`the agent` : prose`the agent ${chip(name)}`
  // Only dux refusing the request says the agent was not created. A fetch that
  // never reached it, or a 5xx (a gateway's included), says nothing either way.
  const refused =
    e instanceof AttachedError || (status !== undefined && status >= 400 && status < 500)
  if (!refused) {
    // A reason that came with a 5xx is said as what the server answered, with
    // no claim either way about the agent: a gateway's short text is not dux's
    // word, and dux's own may say the change was made.
    const reason = status !== undefined && status >= 500 ? serverReason(e) : null
    if (reason !== null && status !== undefined) {
      notifyWarning(
        prose`The server answered the request to create ${lower} with an error (HTTP ${String(status)}): ${reason} Look in the list before creating it again.`,
        { id },
      )
      return
    }
    const why =
      status === 0
        ? "The server could not be reached."
        : status !== undefined
          ? `The server answered with an error (HTTP ${String(status)}).`
          : e instanceof Error && e.message !== ""
            ? e.message
            : "No answer came back."
    notifyWarning(
      prose`It is not known whether ${lower} was created. ${why} The agent may still appear in the list, so look there before creating it again.`,
      { id },
    )
    return
  }
  const agent = name === "" ? prose`The agent` : prose`The agent ${chip(name)}`
  const reason = e instanceof Error && e.message !== "" ? e.message : "The server refused it."
  notifyError(prose`${agent} was not created. ${reason}`, { id })
}

// The longest error answer read out as dux's own words. Its refusals are a
// sentence or two; anything longer is somebody else's page.
const SERVER_REASON_MAX_CHARS = 300

// A short plain-text error answer read as a sentence between the toast's own
// (some start lowercase and end with no stop), or null for an empty answer, a
// JSON body, or an HTML page. It may be dux's or a proxy's, so callers say
// "the server answered" and never speak for either.
function serverReason(e: unknown): string | null {
  if (!(e instanceof SessionsApiError) || e.body !== null) return null
  const text = e.message.trim()
  if (text === "" || text === `request failed (${String(e.status)})`) return null
  if (text.startsWith("<") || [...text].length > SERVER_REASON_MAX_CHARS) return null
  const sentence = text.charAt(0).toUpperCase() + text.slice(1)
  return /[.!?]$/.test(sentence) ? sentence : `${sentence}.`
}

export function closeExistingBranch(): void {
  setState({ existingBranchTarget: null })
}

// Set the flat-list sort mode and persist it to `config.ui.agent_sort` through
// its dedicated endpoint. The override is optimistic, dropped by
// `applyBootstrap` once config matches, and cleared on failure so the UI snaps
// back to the authoritative value.
export function setAgentSort(sort: FlatSortKey): void {
  setState({ agentSort: sort })
  configApi.setAgentSort(sort).catch((e) => {
    setState({ agentSort: null })
    notifyError(
      e instanceof Error ? e.message : "Could not change the agent sort.",
    )
  })
}

// The effective sort mode: optimistic override, else the server-persisted config,
// else the default. Consumers read this, never the raw override field.
export function agentSortValue(s: DuxState): FlatSortKey {
  return s.agentSort ?? s.bootstrap?.agent_sort ?? "active"
}

export function setAgentSearch(query: string): void {
  setState({ agentSearch: query })
}

export function openNewLauncher(): void {
  setState({ newLauncherOpen: true, newLauncherStep: "list" })
}

/** Opens the New dialog's agent-picking step as a dialog of its own: which
 *  agent's copy of the code a new terminal opens in. */
export function openAgentTerminalPicker(): void {
  setState({ newLauncherOpen: true, newLauncherStep: "pick-agent" })
}

export function closeNewLauncher(): void {
  setState({ newLauncherOpen: false })
}

export function openNewAgentPicker(
  intent: DuxState["newAgentPickerIntent"] = "new",
  onlyIds: string[] | null = null,
): void {
  setState({
    newAgentPickerOpen: true,
    newAgentPickerIntent: intent,
    newAgentPickerOnlyIds: onlyIds,
    // Drop a previous answer so a stale count never labels a row while the
    // fresh one is in flight.
    projectWorktreeCounts:
      intent === "from_worktree" ? null : state.projectWorktreeCounts,
  })
  // Only the worktree intent labels its rows with a count, so only it pays for
  // the listing (one git call per project). Kicked off from the click handler
  // that opens the picker, never an effect.
  if (intent === "from_worktree") loadProjectWorktreeCounts()
}

export function closeNewAgentPicker(): void {
  setState({ newAgentPickerOpen: false, newAgentPickerOnlyIds: null })
}

// Dismiss the picker WITHOUT picking anything. Distinct from
// `closeNewAgentPicker`, which a project row calls on its way to opening that
// project's dialog: a parked pull-request reference has to survive that hop and
// must NOT survive this one, or the next from-PR dialog would open prefilled
// with text the user walked away from.
export function dismissNewAgentPicker(): void {
  setState({
    newAgentPickerOpen: false,
    newAgentPickerOnlyIds: null,
    pendingPrReference: null,
  })
}

// Ask the server to fork an existing session into a fresh branched worktree.
// Unlike create, a fork requires a non-empty name (the server rejects empty).
export function forkAgent(sessionId: string, name: string): void {
  sessionsApi
    .create({ kind: "fork", session_id: sessionId, name })
    .catch((e) => toastCreateError(e, "Could not fork the session."))
}

// Ask the server to create an agent checked out on a GitHub PR's head branch.
// `pr` is the raw reference (URL, `#123`, or `123`); the server resolves it via
// `gh pr view`. An empty `name` falls back to the PR head branch, matching the
// TUI prompt default. The lookup+create runs asynchronously: the command returns
// a busy status synchronously and the outcome arrives on the status stream.
export function createAgentFromPr(
  projectId: string,
  pr: string,
  name: string,
  reviewCopyWarned: string | null = null,
): void {
  // Remembered so a refusal that asks about a review copy can reopen the
  // dialog on what was typed. Without this tab having asked for a create, the
  // same refusal is an ordinary error toast.
  //
  // Each submission has an id of its own, which the server echoes on the
  // question it asks, so a question is put back to the submission it answers
  // even when a later one has been sent since.
  const now = Date.now()
  for (const [id, old] of pendingPrSubmissions) {
    if (now - old.at > PENDING_PR_SUBMISSION_MS) pendingPrSubmissions.delete(id)
  }
  const askId = randomAskId()
  pendingPrSubmissions.set(askId, { projectId, pr, name, at: now })
  // The request ends the wait when it fails or the agent exists. A reply of
  // "under way" does not: the answer comes later on the events socket.
  const settle = () => {
    pendingPrSubmissions.delete(askId)
  }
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
    .then((created) => {
      if (!("op_id" in created)) settle()
    })
    .catch((e) => {
      settle()
      toastCreateError(e, "Could not create the agent from the PR.")
    })
}

// The from-PR create this tab last sent, kept for as long as an answer to it
// can still arrive. The refusal comes later over the events socket, not in the
// reply to the request, which only says the create is under way.
const pendingPrSubmissions = new Map<
  string,
  { projectId: string; pr: string; name: string; at: number }
>()

// 128 random bits as hex, from `getRandomValues`: `randomUUID` does not exist
// on the plain-HTTP origins dux is served from, and two tabs must not collide.
function randomAskId(): string {
  const bytes = new Uint8Array(16)
  crypto.getRandomValues(bytes)
  return `pr-${Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("")}`
}
const PENDING_PR_SUBMISSION_MS = 120_000
// Keys of the refusals already put to the user as a question.
const askedKeys = new Set<string>()

function readReviewCopyAsk(
  ask: unknown,
): (Omit<ReviewCopyAsk, "agreed"> & { request: string }) | null {
  const parts = readReviewCopyParts(ask)
  const request = (ask as Record<string, unknown> | null)?.request
  if (!parts || typeof request !== "string") return null
  return { ...parts, request }
}

// The warned word and the warning, checked for shape alone: a malformed one is
// no question.
function readReviewCopyParts(
  ask: unknown,
): Omit<ReviewCopyAsk, "agreed"> | null {
  if (typeof ask !== "object" || ask === null) return null
  const { kind, warned, warning } = ask as Record<string, unknown>
  if (kind !== "review_copy" || typeof warned !== "string") return null
  // The warning has no plain spelling beside it to check the parts against,
  // so they are checked for shape alone and a malformed one is no question.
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

// A pull request clone this tab started ended short of an agent for want of an
// answer on a review copy. Either the worker refused it before cloning or
// adding (the question names the pull request and no project), or the project
// was made and the create refused (it names the project too). The status is the
// create's own, so it is matched on the pull request, not on the operation. A
// dialog the user has open is never overwritten: the toast alone says it.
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
  // Nothing exists yet: the question is `reason:copy branch`, and the form
  // comes back as it was, to be answered and pressed again.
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

// A final for a clone that asked nothing ends its wait; one that asked has
// already been taken above.
function forgetFinishedPrClone(event: EventsServerMessage): void {
  if (!event.key || event.tone === "busy") return
  for (const [id, entry] of pendingPrClones) {
    if (entry.opId === event.key && event.tone === "error") pendingPrClones.delete(id)
  }
}

// Reopen the dialog on the refused create, showing why. Returns whether this
// tab took the question: only the tab that sent the create has the typed
// values to put back.
function askReviewCopy(event: EventsServerMessage): boolean {
  const asked = readReviewCopyAsk(event.ask)
  if (!asked) return false
  // Only the create this tab sent under that id: another surface's question,
  // or one for a create this tab no longer waits for, is an ordinary refusal.
  const pending = pendingPrSubmissions.get(asked.request)
  if (!pending) return false
  pendingPrSubmissions.delete(asked.request)
  if (Date.now() - pending.at > PENDING_PR_SUBMISSION_MS) return false
  if (event.key) {
    if (askedKeys.size >= 20) askedKeys.clear()
    askedKeys.add(event.key)
  }
  // The create's spinner would otherwise outlive the answer that replaces it.
  dismissNotification(event.key ?? ANON_TOAST_ID)
  setState({
    createAgentTarget: { kind: "pr", projectId: pending.projectId },
    createAgentDraft: pending.name,
    createAgentRandomize: false,
    createAgentGeneratedName: null,
    createAgentNamePending: false,
    createAgentPrInput: pending.pr,
    createAgentPrResolving: false,
    createAgentPrError: null,
    createAgentPrRequestId: null,
    createAgentReviewCopy: {
      warned: asked.warned,
      warning: asked.warning,
      agreed: false,
    },
  })
  return true
}

export function setCreateAgentReviewCopyAgreed(agreed: boolean): void {
  const ask = state.createAgentReviewCopy
  if (ask) setState({ createAgentReviewCopy: { ...ask, agreed } })
}

// Text that names a pull request number and nothing else, with or without the
// `#`. It names no repository, so with no project chosen the server can only
// refuse it, and the refusal belongs next to the field that fixes it.
//
// Deliberately the only shape refused in the browser: the full grammar lives in
// `dux_core::pr_reference` and a second copy here would drift.
export function isBareNumberReference(raw: string): boolean {
  return /^#?\d+$/.test(raw.trim())
}

const BARE_NUMBER_REFUSAL =
  "A pull request number on its own does not say which repository it is in. Paste a link, type owner/repo#123, or choose an existing project below."

// Generations for the reference-first resolve. Module-level rather than in
// state because it must keep counting across a dialog that opens and closes.
let prResolveGeneration = 0

// The reference-first submit: resolve the typed reference to a project, then
// branch on the answer. Three shapes, matching the terminal UI exactly.
//
// The resolve runs per submit and is never cached: the answer changes when an
// address is edited, when git's rewrite configuration changes, and when a
// project's path moves, and nothing the browser can see would say so.
function submitPrReferenceFirst(reference: string, name: string): void {
  if (isBareNumberReference(reference)) {
    // Refused before anything is sent, per the design: no project is chosen,
    // so this names nothing dux could look for.
    setState({ createAgentPrError: BARE_NUMBER_REFUSAL, createAgentPrResolving: false })
    return
  }
  // Stamp this submit. A resubmit bumps the generation, which is what
  // supersedes the reply already out.
  const generation = ++prResolveGeneration
  setState({
    createAgentPrResolving: true,
    createAgentPrError: null,
    createAgentPrRequestId: generation,
  })
  sessionsApi
    .resolvePullRequest(reference)
    .then((resolved) => {
      // The generation guard. A reply that is not the one this dialog is
      // waiting for belongs to a question the user has already replaced (they
      // cancelled, retargeted at a project, submitted a different reference,
      // or EDITED either field, since `reference` and `name` here are the
      // values as they were at submit), and acting on it would create an agent
      // from the old reference and close the dialog showing the new one.
      if (state.createAgentPrRequestId !== generation) return
      setState({ createAgentPrResolving: false, createAgentPrRequestId: null })
      const repository = resolved.repository ?? reference
      if (resolved.projects.length === 1) {
        const projectId = resolved.projects[0].id
        armCreateFocus({ kind: "project", projectId })
        createAgentFromPr(projectId, reference, name)
        closeCreateAgent()
        return
      }
      if (resolved.projects.length === 0) {
        if (resolved.clone) {
          // The repository can be fetched: offer that, and keep the picker one
          // click away. Nothing here is a failure, so there is no toast.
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
        // What dux may claim depends on whether the server managed to look at
        // everything. With a project it could not inspect, "no project is a
        // checkout of this" is a certainty dux does not have, and the one
        // project that mattered may be exactly the unreadable one. A lookup
        // that failed is why there is no offer, and is said beside it.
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
      // Either way the picker is offered, over just the matches when there are
      // any. The reference rides across so the project they pick completes it.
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
      // The rejection path needs the same guard: without it a failed stale
      // request clears a newer submit's spinner and shows its error over a
      // dialog asking something else entirely.
      if (state.createAgentPrRequestId !== generation) return
      setState({ createAgentPrResolving: false, createAgentPrRequestId: null })
      notifyError(
        e instanceof Error
          ? e.message
          : "Could not work out which project that pull request is in.",
      )
    })
}

// Submit the name dialog: dispatch create, fork, or create-from-PR based on the
// current target, then close. Mirrors the TUI, where the same name prompt drives
// these flows.
export function submitNameDialog(name: string): void {
  const target = state.createAgentTarget
  if (!target) return
  if (target.kind === "new") {
    armCreateFocus({ kind: "project", projectId: target.projectId })
    submitNewAgent(target.projectId, name, state.createAgentCopyChanges)
    return
  } else if (target.kind === "fork") {
    // A fork lands in the same project as its source session; resolve it so the
    // focus diff is scoped to that project. If the source vanished from the
    // ViewModel, skip auto-focus rather than arming an unscoped token that could
    // grab any project's next new session.
    const forkSource = state.spine?.sessions.find(
      (s) => s.id === target.sessionId,
    )
    const projectId = forkSource
      ? workspaceProjectId(forkSource.workspace)
      : null
    if (projectId) armCreateFocus({ kind: "project", projectId })
    forkAgent(target.sessionId, name)
  } else if (target.projectId === null) {
    // Reference-first: dux has to work out the project before anything is
    // created, so the dialog stays open until the answer arrives.
    submitPrReferenceFirst(state.createAgentPrInput.trim(), name)
    return
  } else {
    // A refusal asked about a review copy: nothing goes out until the box is
    // ticked, and what goes out names the warning it answers.
    const ask = state.createAgentReviewCopy
    if (ask && !ask.agreed) return
    armCreateFocus({ kind: "project", projectId: target.projectId })
    createAgentFromPr(
      target.projectId,
      state.createAgentPrInput.trim(),
      name,
      ask ? ask.warned : null,
    )
  }
  closeCreateAgent()
}

// Reorder every agent as one global list. `orderedIds` must be the complete set
// of session ids: the server validates it as a strict permutation and rejects a
// partial or stale one. The optimistic overlay clears when the next spine
// confirms the order, or on error.
export function reorderAgents(orderedIds: string[]): void {
  setState({ pendingAgentOrder: orderedIds })
  sessionsApi.reorderGlobal(orderedIds).catch((e) => {
    // A rejected reorder is never reconciled by a spine, so the overlay would
    // linger forever. Clear it so the UI snaps back to the authoritative order,
    // then surface the failure. Only this request's own overlay: a later
    // reorder or sort that replaced it is still waiting on its own answer.
    if (state.pendingAgentOrder === orderedIds) setState({ pendingAgentOrder: null })
    notifyError(e instanceof Error ? e.message : "Could not reorder the agents.")
  })
}

// Reorder every terminal as one global list, the twin of `reorderAgents`.
// `orderedIds` must be the complete set of terminal ids of any owner, validated
// server-side as a strict permutation. Terminal order is runtime-only, so it
// resets to creation order on restart. Resolves whether the server took the
// order: it refuses one that moves the terminals of an agent another device
// drives, and what a caller does on the strength of the new order waits for that.
export function reorderTerminals(orderedIds: string[]): Promise<boolean> {
  const rows = agentRowsReordered(shownTerminalOrder(), orderedIds)
  setState({ pendingTerminalOrder: orderedIds })
  const fail = (message: string) => {
    // A rejected reorder is never reconciled by a spine, so the overlay would
    // linger forever. Clear it so the UI snaps back to the authoritative order,
    // then surface the failure. Only this request's own overlay: a later
    // reorder that replaced it is still waiting on its own answer.
    if (state.pendingTerminalOrder === orderedIds) setState({ pendingTerminalOrder: null })
    notifyError(message)
    return false
  }
  const send = () =>
    terminalsApi.reorder(orderedIds).then(
      () => true,
      (e) => fail(e instanceof Error ? e.message : "Could not reorder the terminals."),
    )
  // A take-over this page pressed on a row the order changes is waited out
  // first, as `apiFetch` waits for a request whose address names its row.
  const held = takeoverRefusalForRows(rows)
  if (held === null) return send()
  return held.then((refusal) => (refusal === null ? send() : fail(refusal)))
}

/// Every terminal id in the order on screen: the one just dragged, or the spine's.
function shownTerminalOrder(): string[] {
  const all = (state.spine?.terminals ?? []).slice().sort((a, b) => a.sort_order - b.sort_order)
  const pending = state.pendingTerminalOrder
  return (pending ? reorderById(all, pending) : all).map((t) => t.id)
}

/// The rows of the agents whose own terminals `next` puts in another order
/// than `before`, which are the rows the server judges a reorder by.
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

// Place project and standalone terminals' rows in the agents list, each right
// after the agent it names (null for the top). Silent like the other reorders:
// the list moving is the feedback. A refusal drops that terminal's overlay so
// the row snaps back, then says why.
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
      notifyError(e instanceof Error ? e.message : "Could not move the terminal in the list.")
    })
  }
}

// Reorder one agent's terminal dock, a drag along its strip. The dock's order
// is each terminal's place in the one runtime terminal order, so the agent's
// terminals trade the places they already hold and nothing else moves: no
// other dock, and no row of the agents list, whose sort mode stays as it is.
export function reorderDock(sessionId: string, dockOrder: string[]): void {
  const base = shownTerminalOrder()
  const mine = new Set(dockTerminalIds(sessionId))
  const next = dockOrder.filter((id) => mine.has(id))
  if (next.length !== mine.size) return
  let i = 0
  void reorderTerminals(base.map((id) => (mine.has(id) ? next[i++] : id)))
}

// One-shot reorder of every agent, distinct from `setAgentSort`, which sets the
// shared display mode. Agents are one global list, so the sort persists one
// global order through `reorderAgents`, which the terminal UI's manual order
// shows too, and the optimistic overlay covers every row at once.
export function sortAgents(by: SortKey): void {
  const sessions = state.spine?.sessions ?? []
  if (sessions.length < 2) return
  // The sort's order replaces any in-flight drag's overlay.
  reorderAgents(sortedSessionIds(sessions, by))
}


// Where a picked macro landed: the compose draft, the PTY, or nowhere (an
// unknown macro, or a refusal). The macro popover reads this to decide its
// close-focus target: a compose insert must land focus in the draft, while the
// PTY path keeps today's focus behavior.
export type MacroDestination = "compose" | "pty" | "none"

// Run a macro by name on the pane the picker belongs to, client-side: the text
// comes from the bootstrap document and goes to that pane, resolved by its pty
// id, never to whichever pane mounted last.
//
// With the pane's compose bar up, the RAW text joins the compose draft at the
// caret, because the Send path owns the newline to keystroke transform.
// Otherwise `macroPayloadBytes` applies that transform and the pane writes it
// down its own socket. Neither path appends a submit: the user presses Enter.
//
// A pane this tab does not drive is refused here as well as by its disabled
// control, because a write to a pty nobody drives would claim it: a macro must
// never be how a terminal changes hands. The refusal says so rather than doing
// nothing.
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

// Open the macro-editor dialog, on the edits a Back set aside when there are
// any, else on the saved list (copied, so edits never touch the bootstrap).
// Runs in the click/palette handler that opens the dialog, never an effect.
// `returnFocus` says where focus goes on close.
export function openMacrosDialog(
  returnFocus: (() => HTMLElement | null) | null = null,
): void {
  const opener = lastPageControl()
  macrosReturnFocus =
    returnFocus ?? (() => (opener?.isConnected ? opener : null))
  const setAside = macrosSetAside
  if (setAside !== null) {
    reopenMacrosDialog(setAside, null)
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
  })
}

// Opens the dialog on edits it did not save. When the saved list has moved on
// since they were made, a save would be refused, so the dialog says so at once
// unless `conflict` already does.
function reopenMacrosDialog(edit: MacrosEdit, conflict: string | null): void {
  macrosSetAside = null
  dismissNotification(MACROS_SET_ASIDE_ID)
  const current = state.bootstrap?.macros_version ?? null
  const behind = state.bootstrap !== null && current !== edit.version
  setState({
    macrosDialogOpen: true,
    macrosDraft: edit,
    macrosConflict: conflict ?? (behind ? MACROS_EDIT_BEHIND : null),
    macrosDraftEpoch: state.macrosDraftEpoch + 1,
    macrosEditSession: state.macrosEditSession + 1,
  })
}

// The dialog's own sentence rather than the server's, which tells the user to
// make the edit again when the dialog has kept it.
const MACROS_SAVE_REFUSED =
  "The macro list changed after this dialog read it, so nothing was saved. Reload macros shows the list as it is now and drops your edits. Keep editing keeps them, but saving them is refused until you reload."

const MACROS_EDIT_BEHIND =
  "The macros were changed elsewhere after these edits were made, so saving them would be refused. Reload to start again from the saved list, which drops these edits."

/// Where the Macros dialog hands focus when it closes, as its opener named.
export function macrosDialogReturnFocus(): HTMLElement | null {
  return macrosReturnFocus?.() ?? null
}

export function closeMacrosDialog(): void {
  setState({
    macrosDialogOpen: false,
    macrosDraft: null,
    macrosConflict: null,
  })
}

// The edits a Back closed the dialog on. Back cannot stop to ask, so it sets
// them aside, and the next opening of the dialog, by any route, comes back
// with them; only a discard in the dialog drops them.
let macrosSetAside: MacrosEdit | null = null
const MACROS_SET_ASIDE_ID = "macros-set-aside"

export function setAsideMacrosDraft(edit: MacrosEdit, changes: number): void {
  macrosSetAside = edit
  closeMacrosDialog()
  const what = unsavedChangesLabel(changes)
  // Sticky: the edits are on no screen while the dialog is closed.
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
  reopenMacrosDialog(macrosSetAside, null)
}

/// The notice for a whole-set save refused after its dialog was opened again.
function earlierSaveRefused(what: string): string {
  return `An earlier save of the ${what} was not written: it changed after that save's dialog read it. What you are editing now is untouched. Reload to see the change.`
}

/// Drop the refused edits and reseed the editor from the server's list as it
/// is now.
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

/// Close the refusal and keep the edits; the next save still meets the
/// changed list until the editor reloads it.
export function dismissMacrosConflict(): void {
  setState({ macrosConflict: null })
}

// Writes the edited list in one request, all or nothing, as of the version
// the edits were made against. The dialog closes at once and comes back with
// the edits if nothing was written.
export function saveMacros(edit: MacrosEdit): void {
  // The save replaces the whole list, so one made before the server's list
  // was read would wipe it.
  if (state.bootstrap === null) {
    notifyError("Macros aren't loaded yet. Try again in a moment.")
    return
  }
  const session = state.macrosEditSession
  const macros: MacroView[] = edit.macros.map(({ name, text, surface }) => ({ name, text, surface }))
  configApi.updateMacros(macros, edit.version ?? undefined).catch((e) => {
    const stale = e instanceof SetChangedError
    if (!stale) {
      notifyError(e instanceof Error ? e.message : "Could not save the macros.")
    }
    if (state.macrosDialogOpen && state.macrosEditSession !== session) {
      // The editor was opened again since: leave that edit as it is.
      if (stale) {
        setState({ macrosConflict: earlierSaveRefused("macro list") })
      }
      return
    }
    if (macrosSetAside !== null && state.macrosEditSession !== session) {
      // Edits from a later opening are set aside: they are the newer ones,
      // and the dialog comes back with them rather than over them.
      reopenMacrosDialog(macrosSetAside, stale ? earlierSaveRefused("macro list") : null)
      return
    }
    // Nothing was written, so the dialog comes back with the edits rather
    // than leaving them only in a toast.
    reopenMacrosDialog(edit, stale ? MACROS_SAVE_REFUSED : null)
  })
  closeMacrosDialog()
}

// --- Providers dialog -------------------------------------------------------

let providersReturnFocus: (() => HTMLElement | null) | null = null
let providersSetAside: ProvidersEdit | null = null
let providersReadEpoch = 0
let providersSaveEpoch = 0

const PROVIDERS_SET_ASIDE_ID = "providers-set-aside"

const PROVIDERS_SAVE_REFUSED =
  "The provider list changed after this dialog read it, so nothing was saved. Reload providers shows the list as it is now and drops your edits. Keep editing keeps them, but saving them is refused until you reload."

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
          e instanceof Error ? e.message : "Could not load the providers. Try again in a moment.",
      })
    })
}

function reopenProvidersDialog(edit: ProvidersEdit, conflict: string | null): void {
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
    providersConflict: conflict ?? (behind ? PROVIDERS_EDIT_BEHIND : null),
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
    reopenProvidersDialog(setAside, null)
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
  reopenProvidersDialog(providersSetAside, null)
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
  try {
    const result = await providersApi.save(buildSaveRequest(edit))
    if (saveEpoch !== providersSaveEpoch) return
    closeProvidersDialog()
    // Coalesce with the WebSocket status event in the same anonymous toast slot.
    notifySuccess(wireProse(result.message, result.segments), { id: ANON_TOAST_ID })
    void refetchBootstrap().catch(() => {})
  } catch (e) {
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
        providersDrivenRefusal: e.message,
        providersConflict: null,
      })
      return
    }
    setState({ providersSaving: false })
    notifyError(e instanceof Error ? e.message : "Could not save the providers.")
  }
}

// --- Theater mode ----------------------------------------------------------
//
// One pane, no chrome: the header, the pull-request band and the tab strip
// leave and the terminal takes their height.
//
// Both directions push, so a Back straight after enter-then-exit re-enters
// theater rather than doing nothing. Both write the pane's memory, so returning
// to the pane returns to the mode.

// Theater is a modifier on a pane, and neither the editor nor the phone's
// changes screen is that pane: the address cannot carry the modifier there
// (`theaterSerializable`), so a live flag would make state and URL disagree
// about a mode the user can neither see nor leave. Opening either suspends the
// mode and leaves the pane's memory alone, which is what makes it a round trip.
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

// The layout theater borrows, restored on the way out. Theater unmounts the
// sidebar and the Changes pane without the user having changed any preference,
// so the shell derives its layout from the live `theater` flag and writes none.
//
// The Changes pane's visibility is deliberately absent: it is server-persisted
// config shared by every client, so putting a captured value back would
// overwrite a preference changed elsewhere while the mode was on. The pane
// returns when the suppression lifts, which needs no write at all.
export interface TheaterLayoutSnapshot {
  sidebarOpen: boolean
  sidebarWidth: string
  changesPanePercent: number
}

// The one owner of the snapshot: hand it the patch a commit is about to apply
// and it appends the capture or restore for the `theater` value that patch
// settles on. Two halves of one commit can each have an opinion about the mode,
// both read against the pre-commit state, and the later spread wins the flag.
// Deciding beside either half pairs one half's flag with the other's snapshot,
// which restores a layout captured with the mode off.
function withTheaterLayout(
  patch: Partial<DuxState> & { theater?: boolean },
): Partial<DuxState> {
  const next = patch.theater ?? state.theater
  return { ...patch, ...theaterLayoutPatch(next) }
}

function theaterLayoutPatch(next: boolean): Partial<DuxState> {
  // Nothing changed, so nothing is captured and nothing is put back: a second
  // capture inside the mode would overwrite the layout the user came from with
  // the one the mode imposed.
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

/** Put the focused pane in theater. Nothing focused, nothing to do. */
export function enterTheater(): void {
  if (!state.selectedTarget || state.theater) return
  writeTheaterMemory(theaterMemoryKey(state.selectedTarget), true)
  setState(withTheaterLayout({ theater: true }))
  syncUrl("push")
}

/** Give the chrome back. */
export function exitTheater(): void {
  if (!state.theater) return
  writeTheaterMemory(theaterMemoryKey(state.selectedTarget), false)
  setState(withTheaterLayout({ theater: false }))
  syncUrl("push")
}

/** What the one button in the pane header calls. */
export function toggleTheater(): void {
  if (state.theater) exitTheater()
  else enterTheater()
}

/**
 * A mounted pane lost input ownership of its PTY, so the take-over card is
 * about to cover it. Theater leaves and so does the pane's memory of it:
 * deciding what to do about a take-over wants the chrome in view, and
 * re-entering is then a fresh press. Losing ownership itself stays sticky.
 *
 * Keyed on the PTY's row, not the selection, so an unfocused row forgets too.
 * Within the row on screen only the part shown counts, as for the cover that
 * brings the top bar back: a take-over moves the whole row, so the shown part
 * loses too, and a part off screen losing on its own is not what anybody is
 * looking at.
 */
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

// The theater memory of the row a pty belongs to: an agent tab's agent, a dock
// terminal's agent, or a project or standalone terminal's own row. Null when the
// workspace no longer carries the pty, which leaves nothing to forget.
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

// Open the mobile changes screen over the focused agent. It is a position of its
// own in the URL (`#/agent/<sid>/changes`), so entering it pushes an entry and
// the browser's Back leaves it. There is no matching "go to the terminal screen"
// or "go home" call: focusing a target IS the terminal screen and clearing the
// target IS home, both through the ordinary selection functions.
export function openChangesScreen(): void {
  if (!state.selectedTarget || state.mobileScreen === "changes") return
  setState(withTheaterLayout({ mobileScreen: "changes", ...theaterSuspendPatch() }))
  syncUrl()
}

// What the theater pill's changed-file count does. On a phone that is the
// changes screen. On a computer there is no such screen (the address would
// look like the plain layout and Back would seem to do nothing): the Changes
// pane is the place the files are, and theater is what hides it, so the count
// leaves the mode the way the toggle does and shows the pane if the user had
// hidden it.
export function openChangedFiles(): void {
  if (isMobileViewport()) {
    openChangesScreen()
    return
  }
  exitTheater()
  if (changesPaneEffectivelyHidden(state, isNarrowComputerLayout())) showChangesPane()
}

// Navigate to the parent route rather than stepping browser history. Real route
// changes push; leaving a not-found URL is a fallback, which replaces so Back
// cannot reopen it, or goes back when home is the entry right behind.
export function navigateUp(): void {
  const urlMode = state.routeNotFound ? ("replace" as const) : undefined
  // Belt and braces for the standalone shell: with no editor state left there
  // is nothing for that surface to render but its boot spinner, so the way
  // out must land on the ordinary shell. The clear paths already drop the
  // flag with the editor state (`clearEditorStateSilently`); this guard makes
  // the escape hatch safe even if a future path forgets.
  if (
    state.standaloneEditor &&
    state.editorTarget === null &&
    state.editorRoute === null
  ) {
    setState({ standaloneEditor: false })
    // The surface bit drives the tab title and the attention count, so it has
    // to be re-rendered wherever the flag drops.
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

/// Drop every draft whose target is no longer in the spine. Returns the SAME
/// object when nothing changed, so an unrelated spine push does not invalidate
/// every subscriber that reads the map.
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

/// Drop the kept commit message of every agent no longer in the spine,
/// returning the same object when nothing changed.
function pruneCommitDrafts(drafts: Record<string, string>, spine: Spine): Record<string, string> {
  const live = new Set(spine.sessions.map((s) => s.id))
  const keys = Object.keys(drafts)
  if (keys.every((id) => live.has(id))) return drafts
  const next: Record<string, string> = {}
  for (const id of keys) if (live.has(id)) next[id] = drafts[id]
  return next
}

/// Record (or clear) one target compose draft. Called on every keystroke in the
/// box, so it writes only when the value really moved.
export function setComposeDraft(targetId: string, text: string): void {
  if (composeDraft(state, targetId) === text) return
  const next = { ...state.composeDrafts }
  if (text === "") delete next[targetId]
  else next[targetId] = text
  setState({ composeDrafts: next })
}

/// One target draft read at CALL time, outside a render. The compose-insert sink
/// is registered once and lives across every later keystroke, so reading the
/// draft out of its render closure would splice a macro into whatever the box
/// held when the sink was registered.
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
  // The one way back that is always offered, in every face of the overlay:
  // waiting out a backoff, mid-attempt, or stopped for good. `connect()` resets
  // the events budget to attempt one and the backoff to the floor, and the
  // `terminalEpoch` bump remounts the focused TerminalPane so its PTY socket
  // reattaches rather than waiting out its own gap.
  //
  // That remount is why the compose draft lives in this store and not the pane.
  eventsSocket.connect()
  setState({ terminalEpoch: state.terminalEpoch + 1 })
}

// Expand or collapse the desktop sidebar, and remember the choice.
//
// Inert in theater, as is the width below: the panel is unmounted there, and
// the primitive's keyboard shortcut would otherwise flip a panel nobody can see
// and write the preference for it. Inert rather than exiting the mode, because
// a key meaning "collapse the sidebar" must not become a way out of an
// unrelated mode that has exits of its own.
export function setSidebarOpen(open: boolean): void {
  if (state.theater) return
  if (state.sidebarOpen === open) return
  setState({ sidebarOpen: open })
  persistSidebarOpen(open)
}

// Update the expanded sidebar width during a drag. Pass `persist` on release to
// write the final value to localStorage.
export function setSidebarWidth(width: string, persist = false): void {
  if (state.theater) return
  setState({ sidebarWidth: width })
  if (persist) {
    writeStoredText(SIDEBAR_WIDTH_KEY, width)
  }
}

// The Changes pane's effective visibility (desktop): the per-session override if
// set, else the config default from the bootstrap document, else visible (the
// pre-load window before the first bootstrap fetch lands).
export function changesPaneVisible(s: DuxState): boolean {
  return s.changesPaneOverride ?? s.bootstrap?.show_changes_pane ?? true
}

// Record the live split. Called from the panel group's onLayoutChange on every
// pointer move of a drag (the header's spacer must track the divider, not jump
// to it on release), so it is written far more often than it changes value:
// `setState` re-renders every subscriber, and a pointer move that lands the
// divider on the same percentage twice must not cost one.
export function setChangesPanePercent(percent: number): void {
  const next = Math.min(100, Math.max(0, percent))
  if (state.changesPanePercent === next) return
  setState({ changesPanePercent: next })
}

// Remember a released split, so the Changes divider comes back where it was
// left. Called at the END of a gesture only, never on the per-move cadence
// above, which is the same rule the sidebar's edge follows.
//
// A split at or under the pane's own minimum is not written: a collapse is
// carried by the visibility preference (see `collapseChangesPaneFromDrag`), and
// remembering the zero as well would re-hide a pane the user had reopened.
export function persistChangesPanePercent(percent: number): void {
  if (percent < CHANGES_PANE_MIN_PERCENT) return
  if (percent > CHANGES_PANE_MAX_PERCENT) return
  writeStoredPanePercent(DIVIDER_STORAGE_KEYS.changesPanePercent, percent)
}

// What the header must reserve on its right so the control before the spacer
// lands on the terminal pane's right edge. Zero when the Changes pane is hidden
// and zero in theater, by the same rule the shell lays out with
// (`changesPaneVisible(dux) && !theater`): the mode suppresses the pane without
// touching the preference, so the preference alone would reserve a strip of
// nothing.
export function changesSpacerPercent(s: DuxState, narrow = false): number {
  return changesPaneShown(s, narrow) ? s.changesPanePercent : 0
}

// Whether the computer layout lays the Changes pane out: never in theater; on a
// window narrower than the breakpoint (`narrow`) only once the person opened it
// there, whatever the preference says, because at that width it would be a
// sliver; elsewhere the preference.
export function changesPaneShown(s: DuxState, narrow: boolean): boolean {
  if (s.theater) return false
  return narrow ? s.changesPaneNarrowShown : changesPaneVisible(s)
}

// Close the pane a narrow window opened, as leaving that width does.
export function resetNarrowChangesPane(): void {
  if (state.changesPaneNarrowShown) setState({ changesPaneNarrowShown: false })
}

// A collapsed collapsible panel snaps to its collapsedSize, which defaults to
// 0% (the Changes panel does not override it); the epsilon is that zero plus
// float slop in the reported percentages. Same threshold, and same reasoning,
// as `isExplorerCollapsed` in lib/editorLayout.ts.
export const CHANGES_PANE_COLLAPSE_EPSILON = 1

// Did this layout report take the Changes panel from a measured, open width to
// nothing? That is the one state that strands the pane: zero-width but still
// "visible", so its own menu is inside the zero. An undefined `prevPercent` is
// a panel's first report and never a collapse, or the pane would hide during
// its own mount.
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

// What a layout report means for the drag-collapse latch.
//
//   arm      a collapse arrived mid-gesture; remember it, write nothing yet
//   commit   write the preference now
//   disarm   the pane came back out before the pointer was released
//   restore  nobody asked for this; put the split back and write nothing
//   none     nothing to do
export type ChangesPaneCollapseStep =
  | "none"
  | "arm"
  | "commit"
  | "disarm"
  | "restore"

// A collapse to zero is decided during the drag and written only at its end:
// writing on the report unmounts the separator mid-gesture, and
// react-resizable-panels 4.11.2 re-registers the dead group from its own
// `pointerup`, leaving a phantom separator that swallows presses.
//
// A zero is believed only when the gesture was real: a press the browser claims
// as a scroll reaches the library as a full-scale delta and drives the pane to
// zero unasked, and `reshowPending` is the cached mount width of a pane that
// left at zero, healed by the re-show rather than latched here.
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

// Is the Changes pane out of reach right now: the preference off, or on with
// the pane at zero width? The reopen button gates on this rather than the
// preference alone, so a zero-width pane still has a way back. It reads
// `changesPanePercent` raw, because `changesSpacerPercent` is defined as zero
// while the preference is off and cannot tell the two hidden states apart.
export function changesPaneEffectivelyHidden(s: DuxState, narrow = false): boolean {
  if (narrow ? !s.changesPaneNarrowShown : !changesPaneVisible(s)) return true
  return s.changesPanePercent < CHANGES_PANE_COLLAPSE_EPSILON
}

// A drag collapse writes the same preference the pane's hide item writes, so
// there is one hidden state with one way back. Guarded on current visibility
// because a panel can report zero repeatedly and each write is a config PUT,
// and on theater, which unmounts the pane it is only borrowing and may never
// write that preference for every connected client.
export function collapseChangesPaneFromDrag(): void {
  if (state.theater) return
  if (isNarrowComputerLayout()) {
    resetNarrowChangesPane()
    return
  }
  if (!changesPaneVisible(state)) return
  setChangesPaneVisibility(false)
}

// Show the Changes pane, healing a width of nothing on the way. The preference
// and the split are unrelated variables, so re-showing a pane that was dragged
// to zero would otherwise re-show a zero. A width the user actually chose is
// left alone.
export function showChangesPane(): void {
  if (state.changesPanePercent < CHANGES_PANE_COLLAPSE_EPSILON) {
    setChangesPanePercent(CHANGES_PANE_DEFAULT_PERCENT)
  }
  // At this width the pane is the page's own and the preference is not asked.
  if (isNarrowComputerLayout()) {
    setState({ changesPaneNarrowShown: true })
    return
  }
  setChangesPaneVisibility(true)
}

// Set the Changes pane's visibility and persist it to
// `config.ui.show_changes_pane`. The override is optimistic so the pane moves
// at once, dropped by `applyBootstrap` once config confirms it, and rolled back
// with a toast on error. Resolves to whether the persist succeeded, so a caller
// can gate on it.
export function setChangesPaneVisibility(next: boolean): Promise<boolean> {
  setState({ changesPaneOverride: next })
  return configApi
    .setChangesPaneVisible(next)
    .then(() => true)
    .catch((e) => {
      // Roll the optimistic override back so the pane doesn't strand in the
      // toggled state when the persist fails.
      setState({ changesPaneOverride: null })
      notifyError(
        e instanceof Error ? e.message : "Could not toggle the Changes pane.",
      )
      return false
    })
}

// Toggle the Changes pane's visibility. Called by the Changes actions menu; the
// saved preference itself is the `ui.show_changes_pane` Preferences row.
export function toggleChangesPane(): void {
  if (isNarrowComputerLayout()) {
    setState({ changesPaneNarrowShown: !state.changesPaneNarrowShown })
    return
  }
  setChangesPaneVisibility(!changesPaneVisible(state))
}

// ── The hideable touch terminal-keys bar (ui.mobile_accessory_bar) ─────────
// The key row's own preference, independent of the message box. Where a row is
// on offer at all is `terminalKeysApply` in `composebar.ts`.

// The accessory key bar's effective visibility: the optimistic override if set,
// else the config default, else visible for the window before the first
// bootstrap fetch lands.
export function mobileAccessoryBarVisible(s: DuxState): boolean {
  return (
    s.mobileAccessoryBarOverride ?? s.bootstrap?.mobile_accessory_bar ?? true
  )
}

// Set the accessory key bar's visibility and persist it through the generic
// settings PATCH, which it may use because the preference is a pure render gate
// with no server-side effect. The override is optimistic so the bar moves on
// tap, dropped by `applyBootstrap` once config confirms it, and rolled back
// with a toast on error. Resolves to whether the persist succeeded.
export function setAccessoryBarVisibility(next: boolean): Promise<boolean> {
  const prev = state.mobileAccessoryBarOverride
  setState({ mobileAccessoryBarOverride: next })
  // `quiet: true`: success is silence. The bar visibly moving IS the
  // feedback, so the server is asked to skip its "Settings updated." status
  // for this write; a failed PATCH still toasts below.
  return configApi
    .patchSettings({ ui: { mobile_accessory_bar: next }, quiet: true })
    .then(() => true)
    .catch((e) => {
      // Roll the optimistic override back so the bar doesn't strand in the
      // toggled state when the persist fails, but ONLY while the override
      // still holds the value this call wrote. A newer tap may have landed
      // while this write was in flight, and rolling back over it would snap
      // the bar to a state the user already corrected.
      if (state.mobileAccessoryBarOverride === next)
        setState({ mobileAccessoryBarOverride: prev })
      notifyError(
        e instanceof Error
          ? e.message
          : "Could not save the terminal-keys bar preference.",
      )
      return false
    })
}

// ── Per-PTY input ownership (the `ptyOwnership` ledger) ─────────────────────

// TerminalPane's reporter: record this pane's live ownership verdict for the
// AGENT PTY it renders ("mine" while it holds input, "elsewhere" while another
// connection does), or retire the verdict ("unknown", from the unmount
// cleanup; with the pane gone this client has no live verdict and the
// server-published spine field takes over). Idempotent so the per-render
// effect churn never re-publishes an unchanged verdict.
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

// Which of this page's sockets hold each id. Every terminal this page has open
// on one row acts as one driver and is handed the SAME id, so an id leaves the
// set only when the last socket holding it retires it, never when a sibling
// that is still open does.
const ownPtyConnHolders = new Map<string, Set<unknown>>()

// TerminalPane's other reporter: register (live) or retire (dead) one of this
// client's OWN PTY-socket connection ids, from the socket's `connected` frame
// and its reconnect/close paths. See the `ownPtyConnIds` field doc. `holder`
// names the socket holding it, and defaults to the id itself for a caller with
// one socket per id.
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
  // A tab this page drives says the row is this page's, whatever a spine that
  // has not caught up yet says of its terminals.
  if (tabs.some((t) => s.ptyOwnership?.[t.id] === "mine")) return false
  return (s.spine?.terminals ?? []).some(
    (t) =>
      t.owner.kind === "session" &&
      t.owner.session_id === session.id &&
      ownedElsewhere(t.input_owner),
  )
}

/// The spine's word on whether another device drives a terminal's row: a
/// mounted pane's verdict first, then each tab's owner against this page's ids.
export function terminalActiveElsewhere(s: DuxState, terminalId: string): boolean {
  const tabs = rowTabsOf(s, terminalId)
  const ids = tabs.length === 0 ? [terminalId] : tabs.map((t) => t.id)
  if (ids.some((id) => s.ptyOwnership?.[id] === "elsewhere")) return true
  if (ids.some((id) => s.ptyOwnership?.[id] === "mine")) return false
  return tabs.some(
    (t) => t.input_owner !== undefined && t.input_owner !== "" && !s.ownPtyConnIds?.[t.input_owner],
  )
}

/// The tabs of a terminal's row, the terminal alone when it has no row, or none
/// while the spine does not list it.
function rowTabsOf(s: DuxState, terminalId: string): readonly TerminalView[] {
  const terminals = s.spine?.terminals ?? []
  const terminal = terminals.find((t) => t.id === terminalId)
  if (terminal?.row !== undefined) return terminalRowTabs(terminals, terminal.row.id)
  return terminal === undefined ? [] : [terminal]
}

/** Why this page may not change the row a part belongs to, or null when it
 * may. An agent's tab or terminal answers for the agent's row, a project or
 * standalone terminal for its own. A mounted pane of the row answers first;
 * without one the spine can only say that another device drives. */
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

/** The label of the device driving a part's row, or null when this page does
 * not know it: a mounted pane of the row heard it, or the workspace document
 * names the device behind a connection that is not this page's. */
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
        ...terminals.filter(
          (t) => t.owner.kind === "session" && t.owner.session_id === part.sessionId,
        ),
      ])
    )
  }
  // A project or standalone terminal's row, every tab of it, as `partChangeBlock`.
  const row = terminalRowKeyOf(part.terminalId)
  return rowDriverDevice(row) ?? named(rowTabsOf(s, part.terminalId))
}

// The Task Manager (the app menu's "Task Manager…"). Open/close just flip the
// gate; the dialog derives its rows from the spine and polls the stats itself
// while open.
export function openTaskManager(): void {
  setState({ taskManagerOpen: true })
}

export function closeTaskManager(): void {
  setState({ taskManagerOpen: false, stopAllOpen: false })
}

// The "Force stop everything…" confirmation nested inside the Task Manager.
export function openStopAll(): void {
  setState({ stopAllOpen: true })
}

export function closeStopAll(): void {
  setState({ stopAllOpen: false })
}

/** A row "Force stop everything" leaves running because this page may not
 * change it: an agent with its own terminals, or a terminal that is a row of
 * its own. */
export interface LeftRunning {
  kind: "agent" | "terminal"
  id: string
  name: string
  /** An agent's own running terminals, left with it. */
  terminals: number
  /** An agent that is not running, stopped now or before, so only its
   * terminals were left. */
  terminalsOnly?: boolean
  /** The driving device's label, when this page knows it. */
  device: string | null
  /** Why this page may not change the row. */
  block: RowBlock
  /** What the server said when it refused the row, which then says why in
   * place of `block` and `device`. */
  said?: string
}

/** What "Force stop everything" stops: every running agent and every terminal,
 * except the rows this page may not change, by the answer a row's own Force
 * stop gives (`partChangeBlock`). */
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
    const own = terminals.filter(
      (t) => t.owner.kind === "session" && t.owner.session_id === session.id,
    ).length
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
  // A terminal row is left once, by its name, whichever of its tabs runs.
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

/** The name a terminal's row goes by, its first tab's label, or the terminal's
 * own label when it is no row's tab. */
function terminalRowName(terminals: readonly TerminalView[], terminal: TerminalView): string {
  if (terminal.row === undefined) return terminal.label
  return terminalRowTabs(terminals, terminal.row.id)[0]?.label ?? terminal.label
}

/** What "Force stop everything" leaves running, and why: one sentence per
 * reason, in the order the reasons are first met. */
export function leftRunningProse(left: readonly LeftRunning[]): Prose {
  const byBlock = new Map<RowBlock, LeftRunning[]>()
  const bySaid = new Map<string, LeftRunning[]>()
  const out: ProseSegment[] = []
  for (const part of left) {
    if (part.said === undefined) {
      byBlock.set(part.block, [...(byBlock.get(part.block) ?? []), part])
    } else {
      bySaid.set(part.said, [...(bySaid.get(part.said) ?? []), part])
    }
  }
  for (const [said, parts] of bySaid) {
    if (out.length > 0) out.push(" ")
    out.push("Left running: ")
    parts.forEach((part, index) => {
      if (index > 0) out.push(index === parts.length - 1 ? " and " : ", ")
      out.push(...leftPartProse(part))
    })
    // The server's sentence is about one row, so after several it is said as
    // the answer each of them got.
    out.push(parts.length === 1 ? `. ${said}` : `. Each was refused with the same answer: ${said}`)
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

/** Why "Force stop everything" would stop nothing from this device, or null
 * while it stops something. */
export function stopAllNothingReason(plan: ReturnType<typeof stopAllPlan>): string | null {
  if (plan.agents.length + plan.terminals.length > 0) return null
  if (plan.left.length === 0) return "Nothing is running that this would stop."
  return `Nothing running can be stopped from this device. ${proseText(leftRunningProse(plan.left))}`
}

function leftPartProse(part: LeftRunning): ProseSegment[] {
  if (part.terminalsOnly === true) {
    return [`${formatRegularCount(part.terminals, "terminal")} of agent `, chip(part.name)]
  }
  if (part.terminals === 0) return [`${part.kind} `, chip(part.name)]
  return [
    `${part.kind} `,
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

// Force-stop every running agent (detached, not closed, so its tabs survive) and every
// terminal. Stops refused for somebody attached come back; `only` retries exactly those.
export async function stopAllRunning(
  only: StopAllRefusal | null = null,
  accepted: readonly string[] | null = null,
): Promise<StopAllRefusal | null> {
  const plan = only === null ? stopAllPlan(state) : null
  const agents = only?.agents ?? plan?.agents ?? []
  // One flat collection, so every terminal of every owner is reached by one
  // loop and no owner kind can be missed.
  const terminals = only?.terminals ?? plan?.terminals ?? []
  // One row of the agents list at a time: an agent with its own terminals, or
  // a project or standalone terminal row, every tab of it. A row another device
  // drives refuses every stop in it the same way, so its first refusal ends that
  // row's stops and the rows refused are said once, together, below.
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
  ): Promise<"stopped" | "failed" | "attached" | { said: string }> => {
    try {
      await request
      stopped[kind] += 1
      return "stopped"
    } catch (e) {
      if (e instanceof AttachedError) {
        for (const blocker of e.blockers) blockers.set(blocker.key, blocker)
        return "attached"
      }
      // The refusal's own sentence: the server's names the device driving the
      // row, and the one `apiFetch` gives for this page's own take-over says
      // that it did not land.
      if (isRowDriven(e)) return { said: e.message }
      notifyError(e instanceof Error ? e.message : fallback)
      return "failed"
    }
  }
  // A row the server refused at its terminal `from` on (0 for the agent itself),
  // though this page did not know: everything of it from there is left.
  const refusedRow = (row: StopRow, from: number, terminalsOnly: boolean, said: string) => {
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
    // A terminal row: what is left of it is said once, by the row's name.
    const terminals = state.spine?.terminals ?? []
    const id = rest[0]
    const t = terminals.find((x) => x.id === id)
    left.push({
      kind: "terminal",
      id,
      name: t === undefined ? id : terminalRowName(terminals, t),
      terminals: 0,
      device: null,
      block: "other",
      said,
    })
  }
  await Promise.all(
    [...rows.values()].map(async (row) => {
      // An agent this stop does not reach was not running, so only its
      // terminals can be left.
      let terminalsOnly = row.agent === null
      if (row.agent !== null) {
        const answer = await stop(
          "agents",
          sessionsApi.kill(row.agent, true, accepted),
          "Could not kill the agent.",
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
          terminalDeleteRequest(owner, id, accepted),
          "Could not close the terminal.",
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

/** The stops "Force stop everything" could not make because somebody else is
 * attached, and who. */
export interface StopAllRefusal {
  agents: string[]
  terminals: string[]
  blockers: AttachedBlocker[]
}

// Opens Preferences on `topic`, with any edits a Back set aside. Named no
// topic, it opens on the first one holding a set-aside edit, as Restore does.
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

/// Edits Preferences did not save: each row's draft value, and the saved value
/// it was made over.
export interface PreferencesDraft {
  values: Record<string, SettingValue>
  saved: Record<string, SettingValue>
}

// The edits a Back closed Preferences on. Back cannot stop to ask, so they
// are kept for the next opening, and a sticky toast offers them back.
let preferencesSetAside: PreferencesDraft | null = null
const PREFERENCES_SET_ASIDE_ID = "preferences-set-aside"

// The first topic, in the side list's order, holding one of `draft`'s edits.
function draftTopic(draft: PreferencesDraft): SettingTopic | null {
  const edited = allSettingDescriptors().filter((d) => d.key in draft.values)
  return SETTING_TOPICS.find((t) => edited.some((d) => d.topic === t.id))?.id ?? null
}

/// Close Preferences on `draft`, keeping it for the next opening. `passwordDropped`
/// says the password fields held text, which is never kept.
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
  // Sticky: the edits are on no screen while the dialog is closed.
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

// ── The two first-load screens ───────────────────────────────────────────────
//
// One dialog, two screens, three entry points: the server's automatic offer (via
// `applyBootstrap`) and the app menu's two on-demand items. Only the automatic
// one dismisses on close.

// Open the automatic screen the server offered in the bootstrap document, if any.
// Called from `applyBootstrap`, so it runs on first load AND on every
// `config.changed` refetch; hence the three guards below, each of which is the
// difference between "shown once" and "pops up while you work".
function offerAutomaticFirstLoad(pending: PendingFirstLoad | null): void {
  if (pending === null) {
    // The server has no pending screen. If THIS tab is showing the AUTOMATIC one,
    // it has been settled elsewhere: another browser tab dismissed it, and the
    // server emitted `config.changed` precisely so we find out. Close ours rather
    // than leaving a dialog up over a screen nobody owes an acknowledgement for.
    // Scoped to `automatic`: an on-demand dialog the user opened themselves is
    // never yanked away by a background refetch.
    if (state.firstLoad?.automatic) setState({ firstLoad: null })
    return
  }
  // Already dismissed in this browser session: the server clears its pending
  // screen on dismissal, but a refetch that raced the clear would otherwise
  // re-open what the user just closed.
  if (state.firstLoadDismissed) return
  // A dialog is already up (this screen, or the same screen opened on demand).
  // Re-opening would reset the user's scroll position mid-read.
  if (state.firstLoad !== null) return
  setState({
    firstLoad: {
      screen: pending.screen,
      automatic: true,
      // The server never offers the what's-new screen without notes in hand, so
      // the automatic path never loads and never fails.
      notes: pending.notes ?? null,
      loading: false,
      error: null,
    },
  })
}

// The app menu's "Welcome screen…". Needs no fetch: the copy rides the bootstrap
// document unconditionally, exactly so this entry always works.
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

// The app menu's "What's new…". Opens immediately in a loading state and fetches
// the notes, because the server may have to reach GitHub. Works even when
// `ui.disable_release_notes` is set: that preference suppresses the AUTOMATIC
// screen only. A failure lands in the dialog body AND a toast, never silent.
export function openReleaseNotes(): void {
  setState({
    firstLoad: {
      screen: "whats_new",
      automatic: false,
      notes: null,
      loading: true,
      error: null,
    },
  })
  firstLoadApi
    .fetchReleaseNotes()
    .then((notes) => {
      // Drop a late reply if the user closed the dialog or navigated to the
      // other screen meanwhile.
      if (state.firstLoad === null) return
      if (state.firstLoad.screen !== "whats_new") return
      setState({
        firstLoad: { ...state.firstLoad, notes, loading: false, error: null },
      })
    })
    .catch((e) => {
      const message =
        e instanceof Error ? e.message : "Could not load the release notes."
      notifyError(message)
      if (state.firstLoad === null) return
      if (state.firstLoad.screen !== "whats_new") return
      setState({
        firstLoad: { ...state.firstLoad, loading: false, error: message },
      })
    })
}

// Close the first-load dialog. Closing an automatic screen also dismisses it
// server-side, settling it on both surfaces; an on-demand open dismisses
// nothing.
//
// The close is optimistic and unconditional, since a failed dismissal must not
// trap the user behind a modal, and the re-open guard is set in the same
// `setState`, then rolled back if the write fails. It cannot wait for the POST:
// a `config.changed` arriving in that window would reopen the dialog.
export function closeFirstLoad(): void {
  const open = state.firstLoad
  if (open === null) return
  if (!open.automatic) {
    setState({ firstLoad: null })
    // Nothing to dismiss, but the offer may have been DROPPED while this dialog
    // was up: `offerAutomaticFirstLoad` runs only from `applyBootstrap` and bails
    // when a dialog is already open, and nothing else retries it. Re-check the
    // last bootstrap now that the slot is free, or a real pending screen that
    // landed mid-read is lost for this tab's whole session.
    offerAutomaticFirstLoad(state.bootstrap?.pending_first_load ?? null)
    return
  }
  setState({ firstLoad: null, firstLoadDismissed: true })
  firstLoadApi.dismiss().catch((e) => {
    // The durable record was not written, so this launch's screen is still
    // pending: drop the guard again so the next bootstrap can re-offer it.
    setState({ firstLoadDismissed: false })
    notifyError(
      e instanceof Error
        ? e.message
        : "Could not record this screen as seen; it may appear again.",
    )
  })
}

// Persist the instance identity (browser tab title and favicon colour).
// Nothing is hand-applied here: `applyBootstrap` re-applies the title,
// wordmark and favicon on every client once config confirms them. The success
// toast is the engine's routed status, so only a failure is surfaced here.
// Resolves to whether the persist succeeded, so a dialog can gate on it.
export function setInstanceIdentity(body: {
  title?: string
  favicon?: string
}): Promise<boolean> {
  return configApi
    .setInstanceIdentity(body)
    .then(() => true)
    .catch((e) => {
      notifyError(
        e instanceof Error ? e.message : "Could not rename this instance.",
      )
      return false
    })
}

// Persist the Settings modal's `[ui]` and `[capabilities]` fields; title and
// favicon stay on `setInstanceIdentity`. Same resolves-to-boolean and
// toast-on-error contract as that function, so the dialog can `Promise.all`
// both writes. Nothing is hand-applied here: the refetched bootstrap is the
// single source of truth and the dialog re-seeds from it.
export function saveSettings(
  patch: Parameters<typeof configApi.patchSettings>[0],
): Promise<boolean> {
  return configApi
    .patchSettings(patch)
    .then(() => true)
    .catch((e) => {
      notifyError(e instanceof Error ? e.message : "Could not save settings.")
      return false
    })
}

// Ask every one of an agent's provider processes to shut down. The agent
// detaches (it is NOT deleted) and can be reconnected; the spine refetch flips
// its row to detached. The engine answers with a keyed spinner and replaces it
// with the outcome once the last process is actually gone, so here we only
// surface a transport failure. Companion terminals are killed through the
// existing `deleteTerminal`.
//
// `force` ends the processes at once with no grace. It belongs to the Task
// Manager, which is the panic surface: both its per-row Force stop and its
// "Force stop everything" pass it, and the polite detach in the agent's row
// menu is the only caller that does not.
// Put a managed agent's working copy back at the path it already had, and with
// `restartTabs` restart the running tabs that cannot follow the folder. The
// outcome rides the status stream, like every other keyed operation; only a
// synchronous refusal is reported here. Resolves with who is attached when the
// restart was refused for them, so the dialog can name them and ask again.
export function recreateWorkingCopy(
  sessionId: string,
  restartTabs: boolean,
  accepted: readonly string[] | null = null,
): Promise<AttachedBlocker[] | null> {
  return guardedChange(
    sessionsApi.recreateWorkingCopy(sessionId, restartTabs, accepted),
    (e) =>
      notifyError(
        e instanceof Error ? e.message : "Could not recreate the working copy.",
      ),
  )
}

export function killSessionPty(
  sessionId: string,
  force = false,
  accepted: readonly string[] | null = null,
): Promise<AttachedBlocker[] | null> {
  return guardedChange(sessionsApi.kill(sessionId, force, accepted), (e) =>
    notifyError(e instanceof Error ? e.message : "Could not kill the agent."),
  )
}

// Resolves the blockers when somebody else is attached to what the change would
// end; `null` when it went ahead or failed some other way, which `onError` reports.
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

// The Monaco config.toml editor (the app menu's "Edit config file…"). Open fetches the raw
// file text into the store so the editor seeds from a settled value. The
// monotonic epoch makes each open session unique: a fetch reply is applied only
// if its epoch still matches, so an open-close-open (or Retry) within the fetch
// round-trip can't seed the editor with a previous session's stale content.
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
        configEditorError:
          e instanceof Error ? e.message : "Could not read config.toml.",
      })
    })
}

export function closeConfigEditor(): void {
  // Bump the epoch so any in-flight open fetch is ignored when it resolves.
  configEditorEpoch++
  setState({
    configEditorOpen: false,
    configEditorContent: "",
    configEditorLoading: false,
    configEditorError: null,
    configEditorToken: null,
    configEditorConflict: null,
  })
}

/// Close the conflict notice and keep editing; the next save still meets the
/// changed file until the editor reloads it.
export function dismissConfigEditorConflict(): void {
  setState({ configEditorConflict: null })
}

// Save the edited config.toml. The server validates the TOML before writing: a
// rejection (invalid TOML) surfaces inline via `configEditorError` and keeps the
// modal open so the user can fix it. On a successful write we adopt it with the
// existing reload (best-effort: the file is already persisted), close, and toast.
export function saveConfigEditor(content: string): void {
  setState({ configEditorError: null, configEditorConflict: null })
  configApi
    .writeRawConfig(content, state.configEditorToken ?? "")
    .then(() => {
      // Save persists but does not apply: config.toml is written and the running
      // config is untouched until the user runs "Reload config", which the toast
      // says so the lack of a visible change is not read as a no-op. Not sticky:
      // nothing is lost, and the action it names is a permanent menu entry.
      closeConfigEditor()
      notifySuccess("Saved config.toml. Run “Reload config” to apply it.")
    })
    .catch((e) => {
      if (e instanceof ConfigChangedError) {
        // Nothing was written; the edits stay in the editor, and the dialog
        // offers to reload the file or keep editing.
        setState({ configEditorConflict: e.message })
        return
      }
      setState({
        configEditorError:
          e instanceof Error ? e.message : "Could not save config.toml.",
      })
    })
}
