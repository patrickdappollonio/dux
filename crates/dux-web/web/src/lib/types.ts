// TypeScript mirrors of the Rust web-server view and event wire contracts.

import type { DropPasteProfile } from "@/lib/fileDrop"
import type { AgentWorkspaceWire } from "@/lib/agentWorkspace"
import type { TerminalOwnerWire } from "@/lib/terminalOwner"
import type { Prose } from "@/lib/prose"

export type SessionStatus = "active" | "detached" | "exited"

/** Matches Rust `MacroSurface` serde casing; restricts where a macro is shown. */
export type MacroSurface = "agent" | "terminal" | "both"

/** Text macro from server `[macros]` in config order; newlines are transformed client-side (`macroPayloadBytes`). */
export interface MacroView {
  name: string
  text: string
  surface: MacroSurface
}

export interface ProjectView {
  id: string
  name: string
  path: string
  default_provider: string
  explicit_default_provider: string | null
  auto_reopen_agents: boolean | null
  startup_command: string | null
  env: Record<string, string>
  current_branch: string
  branch_status: string
  path_missing: boolean
  /** The project's configured leading/default branch, or null when not detected. */
  leading_branch: string | null
  /** RFC 3339 timestamp of when the project was added, or "" when no store row
   * exists yet. */
  created_at: string
  /** A digest of the whole question a delete of the project asks git, the
   * same for the same question while the server runs. A delete of the project
   * is asked about again when it changes. */
  delete_question?: string
}

/** One branch "Change base branch" could move a project to
 * (`GET /api/v1/projects/{id}/branches`). */
export interface BranchChoiceView {
  name: string
  /** `"remote"` is a branch only origin has: choosing it creates the local
   * branch, tracking origin's, before the switch. */
  location: "local" | "remote"
  /** Path of another worktree holding this branch checked out (blocks selection),
   * or `null` when free. */
  held_by: string | null
}

export interface PrView {
  number: number
  state: "open" | "draft" | "merged" | "closed"
  title: string
  url: string
  /** The same as `attached`, under its older name. */
  overridden: boolean
  host?: string
  owner_repo?: string
  /** Whether it lives in the agent's own repository, so it can be named `#418`
   * rather than `acme/infra#77`. */
  own_repo?: boolean
  /** The branch it merges from, once GitHub has said. */
  head_branch?: string
  /** dux found it on one of the agent's branches. */
  found?: boolean
  /** The user attached it; detach is offered only for one of these. */
  attached?: boolean
  /** Why a PR is hidden (`"finished"` is governed by `ui.hide_finished_pull_requests`
   * and cannot be unhidden manually); absent on shown PRs. */
  hidden_reason?: "by_you" | "finished"
  created_at?: string
  updated_at?: string
  closed_at?: string
  merged_at?: string
}

export interface PrKeyView {
  host: string
  owner_repo: string
  number: number
}

/** One branch the agent's worktree has been on, with its pull requests. */
export interface PrBranchView {
  name: string
  /** The names a rename moved it away from, oldest first. */
  former_names: string[]
  current: boolean
  /** When dux first saw the agent on it; absent for one not recorded yet. */
  first_seen_at?: string | null
  /** Its pull requests, shown ones first in the agent's order, then hidden ones. */
  prs: PrKeyView[]
}

/** The branches read behind the Pull requests dialog's Branches view. */
export interface PrBranchesView {
  /** Newest first. */
  branches: PrBranchView[]
  /** Every other pull request, shown or hidden: attached ones, and found ones
   * whose head is a branch the list leaves out or is not known yet. */
  on_no_listed_branch: PrKeyView[]
}

/** How a tab's last run ended; unknown `ending` values fall back to the generic message. */
export interface TabRunVerdict {
  ending: string
  /** Exit code for `exited` only; `null` or absent on every other ending. */
  status?: number | null
  /** The spawn error, for `launch_failed` only. */
  error?: string | null
  /** For `conversation_missing`: `gone`, `open_elsewhere` or `did_not_open`. */
  wording?: string | null
  /** For `conversation_blocked`: what is in the way, and that agent's name. */
  blocked?: {
    reason: string
    session_id: string
    tab_id: string
    agent_label: string
  } | null
  /** When the run ended, on the server's run clock: aged by `lib/serverClock.ts`. */
  ended_at: number
  excerpt: string[]
}

/** One provider tab sharing its agent's worktree; resolve slot ownership via `isFirstTab`.
 * Dormant tabs (`has_live_process === false`) do not open a PTY socket because subscribing spawns the provider. */
export interface AgentTabView {
  id: string
  provider: string
  order: number
  /** When the tab was created (ms since the epoch). Duplicate provider labels are
   * numbered by it, so a tab keeps its name when dragged. Missing reads as `0`. */
  created_at_ms?: number
  working: boolean
  /** This tab is streaming keystroke-level input, a finer cue than `working`.
   * Rolled up any-tab into `SessionView.typing`; missing normalizes to `false`. */
  typing: boolean
  /** This tab needs attention (a permission prompt, a finished turn) the user has
   * not yet looked at. Rolled up any-tab into `SessionView.needs_attention`. */
  needs_attention: boolean
  /** This tab's last turn failed and its CLI has reported nothing else since. */
  turn_failed?: boolean
  /** That failure, and nobody has looked at the tab since. */
  turn_failed_unseen?: boolean
  has_output: boolean
  has_live_process: boolean
  /** Names of the inherited variables dux held back from this tab's live process; never values.
   * Missing from an older server, which reads as none. */
  held_back_variables?: string[]
  /** True when the last run failed to launch or exited non-zero (memory-only;
   * meaningful while `!has_live_process` to hold the dormant card for explicit start). */
  last_run_failed?: boolean
  /** Failure verdict for the dormant card; present when `last_run_failed` is true,
   * else null/absent (both fall back to the generic message). */
  last_run_verdict?: TabRunVerdict | null
  /** Whether dux keeps this tab's own conversation, so starting it reopens it. */
  conversation_tracked?: boolean
  /** Whether closing this tab will show the command that opens its conversation:
   * only a tracked, used conversation of the tab's own CLI has one. */
  close_shows_command?: boolean
  /** What starting this tab does instead of continuing, when another agent in its
   * folder makes it start a new conversation; null/absent otherwise. */
  start_note?: Prose | null
  /** Live process's file-drop paste profile, falling back to `bootstrap.provider_drop_paste`
   * when null/absent (see `dragDropPasteFormFor`). */
  drop_paste?: DropPasteProfile | null
  /** PTY-socket connection id currently driving this tab (same id space as `pty.owner`
   * and the PTY `connected` frame, not the events-socket id; see `sessionActiveElsewhere`). */
  input_owner?: string
  /** The raw `User-Agent` of the device behind `input_owner`, when it sent one:
   * how a page with no socket of the row names who drives it. */
  input_owner_device?: string
}

export interface TerminalView {
  id: string
  /** Tagged terminal owner; inspect through `lib/terminalOwner.ts`. */
  owner: TerminalOwnerWire
  label: string
  has_output: boolean
  /** The terminal emitted PTY output within the last second (hysteresis boolean,
   * mirroring `SessionView.working`). Missing normalizes to `false`. */
  working: boolean
  /** The terminal is streaming keystroke-level input, a finer cue than `working`.
   * Missing normalizes to `false`. */
  typing: boolean
  /** PTY-socket connection id driving this terminal; mirrors `AgentTabView.input_owner`. */
  input_owner?: string
  /** The mirror of `AgentTabView.input_owner_device`. */
  input_owner_device?: string
  /** Running foreground command (refreshed at most every ~2s), or null when idle;
   * displayed title falls back to `label` (`terminalTitle`). */
  foreground_cmd: string | null
  /** Runtime-only ascending manual order (stamped at spawn, updated on reorder);
   * resets on restart and normalizes missing to `0`. */
  sort_order: number
  /** RFC 3339 spawn time, immutable after spawn, in the same representation as
   * `SessionView`'s timestamps. Missing normalizes to "". */
  created_at: string
  /** RFC 3339 timestamp of the terminal's last PTY activity, falling back to the
   * spawn time when there has been none. Missing normalizes to "". */
  updated_at: string
  /** Runtime-only manual placement for list terminals: id of the preceding agent,
   * or `null` for top of list / session-owned terminals. */
  list_after: string | null
  /** The row of the agents list a project or standalone terminal is a tab of,
   * and its place among the row's tabs. Absent for an agent's own terminal. */
  row?: TerminalRowPlace
}

/** Where a project or standalone terminal sits in its row. */
export interface TerminalRowPlace {
  /** The row's id, the same for the row's whole life whichever tabs close. */
  id: string
  /** This tab's place among the row's open tabs, from 0; the row is named after tab 0. */
  tab_index: number
  /** How many open tabs the row has; its closing ones are not counted. */
  tab_count: number
}

/** A terminal a person closed whose shell has not exited yet (`Spine.closing_terminals`),
 * drawn in its place until it does. It has no socket and takes no typing; closing
 * it again with `force_stop` stops its shell at once. Never in `Spine.terminals`. */
export interface ClosingTerminalView {
  id: string
  owner: TerminalOwnerWire
  /** Its label as it was when it was closed. */
  label: string
  /** The manual position it sorts by, as `TerminalView.sort_order`. */
  sort_order: number
  /** RFC 3339 spawn time. */
  created_at: string
  /** When it last printed as it was closed, RFC 3339, as `TerminalView.updated_at`. */
  updated_at: string
  /** The program it ran in the foreground as it was closed, which the list's
   * search still matches, as `TerminalView.foreground_cmd`. */
  foreground_cmd: string | null
  /** The agent its row sits after, as `TerminalView.list_after`; absent for the top. */
  list_after?: string
  /** Its row and its place there; absent for an agent's own terminal. */
  row?: ClosingRowPlace
  /** Who drives the row it is drawn in, as `TerminalView.input_owner`: a row whose
   * every tab is closing has no open terminal to say it. */
  input_owner?: string
  /** The mirror of `TerminalView.input_owner_device`. */
  input_owner_device?: string
}

/** Where a closing terminal sits in its row, among the open tabs. */
export interface ClosingRowPlace {
  /** The row's id. */
  id: string
  /** How many of the row's open tabs come before it: it is drawn just before the
   * open tab whose `tab_index` is this, or last. */
  open_tabs_before: number
  /** What the row is named and sorted by while every tab of it is closing;
   * absent while any tab of it is open. */
  list_row?: ClosingListRow
}

/** What a terminal row whose every tab is closing is named and sorted by in the
 * agents list: what it was named and sorted by just before its last open tabs
 * closed. */
export interface ClosingListRow {
  /** The name it sorts by. */
  name: string
  /** When its oldest tab then was spawned, RFC 3339. */
  created_at: string
  /** When its tabs then last printed, RFC 3339. */
  updated_at: string
}

/** An agent's tab a person closed whose program has not exited yet
 * (`SessionView.closing_tabs`), drawn in its strip place until it does. It has no
 * socket and cannot be started, typed into or moved; closing it again with
 * `force_stop` stops its program at once. Never in `SessionView.tabs`. */
export interface ClosingTabView {
  id: string
  provider: string
  /** Its strip label, numbered with the agent's open tabs and its other closing
   * ones, as `Engine::tab_strip_labels` in `dux-core` numbers them. */
  label: string
  /** When the tab was created (ms since the epoch). */
  created_at_ms: number
  /** How many of the agent's open tabs come before it: it is drawn just before
   * the open tab whose `order` is this, or last. */
  open_tabs_before: number
}

export interface SessionView {
  id: string
  title: string | null
  provider: string
  /** Tagged agent workspace (managed worktree vs standalone folder);
   * branch on it via `lib/agentWorkspace.ts`. */
  workspace: AgentWorkspaceWire
  status: SessionStatus
  auto_reopen_enabled: boolean
  /** The pull request the agent shows: the first of `prs`. */
  pr?: PrView
  /** Every pull request the agent shows, in its order. Absent when none. */
  prs?: PrView[]
  /** The pull requests the user hid. Absent when none. */
  prs_hidden?: PrView[]
  /** Agent's remote repository once resolved; absent before resolution and for standalone agents. */
  own_repository?: { host: string; owner_repo: string }
  /** The open or draft pull request that would keep the branch's old name if
   * the branch were renamed. Absent when none. */
  rename_warning_pr?: number
  pr_sort?: "automatic" | "manual"
  /** Moves whenever the agent's pull requests, their order or its branch list
   * change. */
  pr_revision?: number
  /** Session-slot tab id (moves to the leftmost tab if closed; read via `isFirstTab`
   * in `lib/agentTabs.ts`). Missing normalizes to the session id. */
  slot_tab_id: string
  /** Server-computed detachability; read via `agentIsDetachable` in
   * `lib/detachAgent.ts` (falls back to scanning `tabs` for older servers). */
  detachable?: boolean
  /** Provider tabs in strip order (left to right, including `slot_tab_id`);
   * missing normalizes to `[]`. A closed tab is in `closing_tabs` instead. */
  tabs: AgentTabView[]
  /** The tabs a person closed whose program has not exited yet, in strip order.
   * Absent when none. */
  closing_tabs?: ClosingTabView[]
  has_output: boolean
  /** Hysteresis boolean: the agent emitted PTY output within the last second.
   * Drives the "working" ping-ring animation on the active status badge. */
  working: boolean
  /** Any of the agent's tabs is streaming keystroke-level input, a finer cue than
   * `working`, rolled up any-tab. Missing coerces to `false`. */
  typing: boolean
  /** Any-tab rollup of `needs_attention` (drives sidebar dot, tab count, and favicon);
   * missing normalizes to `false`. */
  needs_attention: boolean
  /** Any-tab rollup of `AgentTabView.turn_failed`. */
  turn_failed?: boolean
  /** Any-tab rollup of `AgentTabView.turn_failed_unseen`. */
  turn_failed_unseen?: boolean
  /** RFC 3339 / ISO 8601 creation time. Backs the sort-by-creation command. */
  created_at: string
  /** RFC 3339 / ISO 8601 last-update time. Backs the sort-by-last-update command. */
  updated_at: string
  /** Last focused tab id for return navigation; resolve via `resolveFocusedTab`
   * in `lib/agentTabs.ts` (explicit `#/agent/:id/tab/:t` deep links take precedence). */
  last_focused_tab?: string | null
}

/** One startup-command log file, shared by both scopes of the viewer: one
 * agent's runs, and every run across a project's agents. */
export interface StartupLogEntry {
  name: string
  /** RFC 3339 last-modified time, or null when unavailable. */
  modified_at: string | null
}

export interface StartupLogContent {
  name: string
  content: string
}

/** Startup-command log listing (newest first) with the newest file's contents
 * pre-loaded (`selected` is null when no logs exist). Shared by agent and project scopes. */
export interface StartupLogsList {
  entries: StartupLogEntry[]
  selected: StartupLogContent | null
}

export interface DirEntryView {
  path: string
  label: string
  is_git_repo: boolean
  is_parent: boolean
}

/** Folder shortcut row built by `dux_core::standalone_shortcuts` for the standalone
 * agent picker; selectable exactly when `reason` is null. */
export interface ProjectShortcutView {
  project_id: string
  name: string
  /** Display path with home collapsed by the server. */
  folder_label: string
  /** Absolute path on the server. */
  path: string
  state:
    | "available"
    | "already_has_agent"
    | "folder_missing"
  /** Server-provided disable reason, or null when selectable. */
  reason: string | null
}

export interface ProjectShortcutListView {
  caption: string
  rows: ProjectShortcutView[]
}

// A managed-worktree candidate for the "Attach worktree" flow. `adoptable` is
// false (with a `reason`) when the worktree already has an agent.
export interface ProjectWorktreeEntryView {
  worktree_path: string
  /** Display label: the branch name, or a server-generated `"detached <sha>"` stand-in. */
  branch_name: string
  /** Actual branch name, or null when detached (used for branch-delete eligibility). */
  branch: string | null
  adoptable: boolean
  /** Whether the manager offers to remove it: `held` while an agent, something else or a
   * removal under way keeps it, `elsewhere` when this project does not remove it (`note`
   * says why). */
  removal: "offered" | "held" | "elsewhere"
  /** `gone` when its folder is gone, so removing it only unregisters it from git. */
  folder: "here" | "gone"
  /** Why dux does not remove it here, or that its folder is gone and what removing it
   * does; null when the row has nothing to say. */
  note: Prose | null
  reason: string | null
  /** True when the worktree has uncommitted or untracked changes. */
  dirty: boolean
  // The agent holding a non-adoptable worktree; its display name is resolved
  // client-side from the spine (`title || branch_name`).
  agent_id: string | null
  /** True while teardown or git removal is already in progress. */
  being_removed: boolean
  /** External blocker sentence (excluding the owning agent), or null. */
  in_use?: string | null
  /** `unknown` when dux cannot tell whether it or the person made the worktree:
   * never adoptable, and removed only after a confirmation that says so. */
  maker: "dux" | "unknown"
  /** Uncommitted files of an `unknown` row, or null when not counted. */
  uncommitted_files: number | null
  /** git's reason when dux could not look for uncommitted files, else null. */
  uncommitted_files_error: string | null
  /** Why dux cannot tell who made an `unknown` row, which the row says; null for dux's. */
  maker_doubt: MakerDoubt | null
}

/** Why dux cannot tell who made a worktree; mirrors `dux_core::worker::MakerDoubt`. */
export type MakerDoubt = "in_dux_folder" | "through_link" | "records_unread" | "made_here_once" | "folder_unread"

/** Why no agent may be started in a worktree; mirrors `dux_core::worker::WorktreeUnavailable`. */
export type WorktreeUnavailableView =
  | { kind: "project_checkout" }
  | { kind: "other_project_checkout"; name: string }
  | { kind: "main_working_tree" }
  | { kind: "held_by_agent"; name: string }
  | { kind: "outside_project_folder" }
  | { kind: "maker_unknown"; doubt: MakerDoubt }
  | { kind: "folder_gone" }
  | { kind: "no_branch" }

/** One of the project's worktrees the manager lists but never removes: the
 * person's own, or one dux cannot tell who made; never the project's checkout. */
export interface PersonsWorktreeView {
  worktree_path: string
  /** The path with the server's home written `~`. */
  worktree_label: string
  /** Display label: the branch name, or a `"detached <sha>"` stand-in. */
  branch_name: string
  branch: string | null
  agent_id: string | null
  /** Why no agent may be started in it, or null when one may. */
  unavailable: WorktreeUnavailableView | null
  /** Why dux cannot tell who made it, or null for one the person made. */
  maker_doubt: MakerDoubt | null
}

/** Worktree directory left behind after git finished removal (e.g. concurrent writes);
 * normalized from `LeftoverFolderWire` via `normalizeLeftover`. */
export interface LeftoverFolderView {
  path: string
  /** Kept branches eligible for deletion. */
  branches: string[]
  /** Kept branches that cannot be deleted, with reasons. */
  undeletable: UndeletableBranchView[]
  // The provenance of the agent's branch, or null when the worktree manager's
  // own removal left the folder (its branch is then one dux created).
  branch_provenance: "created" | "attached" | "adopted" | "unknown" | null
  left_by: "agent" | "manager"
  /** True when either the folder or at least one kept branch can be deleted. */
  offers_delete: boolean
  /** Active blocker sentence from `dux-core` (disables delete while non-null). */
  in_use: string | null
  /** False when the folder is already gone on disk and only kept branches remain. */
  folder_present: boolean
}

/** Kept branch that will not be deleted; `path` is set for `"checked_out"` and
 * `reason` holds git's message for `"unchecked"`. */
export interface UndeletableBranchView {
  name: string
  why: "no_commit" | "checked_out" | "moved" | "unchecked"
  path?: string
  reason?: string
}

// A left-over folder as the server sends it. An older server sends no
// `undeletable`, `left_by` or `offers_delete`.
export type LeftoverFolderWire = Omit<
  LeftoverFolderView,
  "undeletable" | "left_by" | "offers_delete"
> &
  Partial<Pick<LeftoverFolderView, "undeletable" | "left_by" | "offers_delete">>

// The answer to a left-over folder delete. Every decided outcome, refusals
// included, arrives this way; `segments` carries the names in `message`.
export interface DeleteLeftoverFolderReply {
  removed: boolean
  warning: boolean
  message: string
  segments: unknown
}

/** Default-branch mismatch warning for a candidate project path (`heuristic` when
 * default branch is uncertain; null on the reply when already on the default branch). */
export type BranchWarningView =
  | { kind: "known"; default_branch: string }
  | { kind: "heuristic" }

/** Candidate project path kind: work-tree root, bare root, blocked repo subdir,
 * or non-repo (`"plain"`, offered git init). Missing defaults to `"repo"`. */
export type InspectKind = "repo" | "bare" | "repo_subdir" | "plain"

export interface ChangedFileView {
  status: string
  path: string
  additions: number
  deletions: number
  /** The file's modification time and size as the server read them; absent on a folder row or a file it could not stat. */
  stamp?: string
  binary: boolean
  /** True for `.gitattributes` `-diff` text files (no line counts, but opens in
   * the diff viewer as text); mutually exclusive with `binary`. */
  diff_excluded: boolean
  /** Source path for renames; absent for every other status. */
  renamed_from?: string
  /** Set on folded folder rows (`path` has no trailing slash) or plain-folder symlinks; absent on ordinary file rows.
   * `"directory"` is an untracked or whole-staged folder. */
  kind?: "directory" | "nested_repository" | "linked_worktree" | "symlink"
  /** Recursive file count for a `"directory"` row (excludes `nested_repositories`). */
  file_count?: number
  /** Untracked nested repositories inside a `"directory"` row (preserved on folder delete); absent when 0. */
  nested_repositories?: number
  /** Linked worktrees of this repo inside a `"directory"` row; absent when 0. */
  linked_worktrees?: number
  /** Opaque fingerprint for a `"directory"` row (file sizes/mtimes unstaged, index
   * entries staged); absent if too large to fingerprint. */
  fingerprint?: string
  /** Staged side only: nested repositories omitted when staging a `"directory"` row; absent when 0. */
  nested_repositories_not_staged?: number
  /** Staged side only: the same, for worktrees of this repository. */
  linked_worktrees_not_staged?: number
  /** Worktree-relative paths of bare repositories inside a `"directory"` row
   * (counted in `file_count` by git, preserved on folder delete); absent when none. */
  bare_repositories?: string[]
  /** How many of `file_count` sit inside those bare repositories. */
  files_in_bare_repositories?: number
  /** Worktree-relative paths of nested repos and linked worktrees inside a
   * `"directory"` row (staged side: those left out of staging); absent when none. */
  repositories_inside?: string[]
  /** True when the entry's on-disk name is not valid UTF-8 and cannot be edited. */
  non_utf8_name?: boolean
}

export interface ChangedFiles {
  staged: ChangedFileView[]
  unstaged: ChangedFileView[]
  /** Session id of the watched worktree, or `null` when unwatched; UI renders
   * these lists only while this matches the selected session. */
  watched_session_id: string | null
}

/** Fallback xterm.js scrollback before bootstrap arrives; mirrors `agent_scrollback_lines` in `config.rs`. */
export const DEFAULT_SCROLLBACK_LINES = 10000

/** One project's sessions, grouped for the sidebar. `orphaned` marks a group
 * whose project record is gone; its `name` is then a short id slice. */
export interface SidebarGroup {
  project_id: string
  name: string
  orphaned: boolean
  path_missing: boolean
  session_ids: string[]
}

/** Core-computed sidebar grouping. `agentless_start`, when non-null, is the
 * index in `groups` where the "projects with no agents" section begins. */
export interface SidebarModel {
  groups: SidebarGroup[]
  agentless_start: number | null
}

// The broadcast frame, carrying only `changed_files`. The data itself is owned
// by the store's `changes` slice; this type exists to mirror the wire frame.
export interface ViewModel {
  changed_files: ChangedFiles
}

export type ConnState = "connecting" | "open" | "closed" | "failed"

// /ws/events frames: flat JSON objects discriminated by `event`.

/** Server-to-client resource-change frame; `rev` is monotonic per session. */
export interface ResourceEvent {
  event: string
  id?: string
  rev?: number
}

/** Server-to-client `/ws/events` frame discriminated by `event` (terminal changes
 * fold into `sessions.changed`; there is no `terminals.changed`). */
export interface EventsServerMessage {
  event: string
  /** Resource id (`session.changes`)
   *  OR the per-connection id (`connected`). */
  id?: string
  /** Monotonic per-session revision (`session.changes`), or the workspace
   *  document's revision (`workspace`). */
  rev?: number
  /** Full `workspace` frame payload (same shape as `GET /api/v1/workspace`),
   * typed `unknown` so ingestion goes through `normalizeWorkspace`. */
  workspace?: unknown
  /** The server's run clock as the `workspace` frame was sent, which the
   *  document's verdicts are aged against (`lib/serverClock.ts`). */
  clock?: number
  /** Claiming PTY-socket connection id on `pty.owner` (compare with own PTY socket id). */
  owner?: string
  /** Monotonic ownership epoch on `pty.owner`; clients ignore lower epochs. */
  epoch?: number
  /** Claimer's raw `User-Agent` on `pty.owner`; absent otherwise. */
  device?: string
  /** Status correlation key (`status`/`status_cleared`); null/absent = the
   *  anonymous slot. */
  key?: string | null
  /** Status tone (`status`): "busy" | "info" | "warning" | "error". */
  tone?: string
  message?: string
  /** Structured `Prose` segments for `status` (`lib/prose.tsx`), typed `unknown`
   * for validation at `wireProse`. */
  segments?: unknown
  /** Whether a `status` toast persists until dismissed (absent reads as `false`;
   * see `NotifyOptions.sticky` in `lib/notify.ts`). */
  sticky?: boolean
  /** Optional prompt payload on `status`, validated by `readReviewCopyAsk` in `lib/store.ts`. */
  ask?: unknown
  /** Status scope (`"all"` broadcast or `{ connection }` targeted); routed by
   * `lib/statusRouting.ts` (standalone editor ignores broadcasts). */
  scope?: string | { connection: string }
}

/** Client-to-server topic subscriptions (`"sessions"` or `"session:<id>:changes"`). */
export interface EventsClientMessage {
  subscribe?: string[]
  unsubscribe?: string[]
}

/** `GET /api/v1/operations/{id}` snapshot; `state` is `"running"`/`"unknown"` or
 * terminal (`"succeeded"`/`"failed"`/`"partial"`), and `created` lists created ids. */
export interface OperationView {
  id: string
  state: string
  created: string[]
}
