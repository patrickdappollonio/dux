// TypeScript types mirroring the dux web server contract. These shapes must stay
// in sync with the Rust view/event definitions on the server side.

import type { DropPasteProfile } from "@/lib/fileDrop"
import type { AgentWorkspaceWire } from "@/lib/agentWorkspace"
import type { TerminalOwnerWire } from "@/lib/terminalOwner"

export type SessionStatus = "active" | "detached" | "exited"

// A macro's surface restriction, matching the Rust `MacroSurface` serde casing:
// "agent" shows only on a focused agent pane, "terminal" only on a focused
// companion terminal, "both" on either.
export type MacroSurface = "agent" | "terminal" | "both"

// A text macro projected from the server's `[macros]` config, in config order.
// `text` is exposed because the web session is authenticated; its newline
// transform is applied client-side (`macroPayloadBytes`).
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
}

/** One branch "Change base branch" could move a project to
 * (`GET /api/v1/projects/{id}/branches`). */
export interface BranchChoiceView {
  name: string
  /** `"remote"` is a branch only origin has: choosing it creates the local
   * branch, tracking origin's, before the switch. */
  location: "local" | "remote"
  /** The folder of another worktree (an agent's, typically) that has the
   * branch checked out. Git refuses to check a branch out twice, so it cannot
   * be chosen. Null for a free branch. */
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
  /** Why a hidden one is hidden: the user hid it, or it is finished and
   * `ui.hide_finished_pull_requests` hides it, so it cannot be shown by hand.
   * Absent on one the agent shows. */
  hidden_reason?: "by_you" | "finished"
  created_at?: string
  updated_at?: string
  closed_at?: string
  merged_at?: string
}

/** Which pull request a change names. */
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

/** How a tab's last run ended, recorded at the moment it ended. An unrecognised
 * `ending` must fall back to the generic sentence rather than being printed. */
export interface TabRunVerdict {
  ending: string
  /** The exit status, for `exited` only. Null on every other kind, and a caller
   * must never print a fallback number the server did not report. */
  status?: number | null
  /** The spawn error, for `launch_failed` only. */
  error?: string | null
  /** When the run ended, on the server's run clock: aged by `lib/serverClock.ts`. */
  ended_at: number
  excerpt: string[]
}

// One provider tab of an agent, sharing the agent's worktree.
// Which tab holds the session slot is named by `SessionView.slot_tab_id`, read
// through `isFirstTab`: never a position or a session id, and resume eligibility
// is likewise decided at launch rather than by position. A dormant tab
// (`has_live_process` false) must render without opening the PTY socket, because
// subscribing force-launches the provider server-side.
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
  has_output: boolean
  has_live_process: boolean
  /** This tab's last run ended badly: a launch that failed, or a non-zero exit.
   * Only meaningful while `has_live_process` is false, where it tells apart a
   * dormant tab selecting should start from one that waits for an explicit press.
   * Memory-only server-side; missing reads as "no failure recorded". */
  last_run_failed?: boolean
  /** Why the last run ended badly, when, and its last lines on screen: what the
   * dormant card prints instead of "something went wrong". Present exactly when
   * `last_run_failed` is true, null on a healthy tab, and both null and absent
   * fall back to the generic sentence. */
  last_run_verdict?: TabRunVerdict | null
  /** What this tab's live process launched with, for a file dropped onto its
   * pane: the paste form and the command that identifies the receiving CLI.
   * Absent or null when no process is live, falling back to
   * `bootstrap.provider_drop_paste` by provider name. It rides the spine rather
   * than the bootstrap document because it changes when a process launches or
   * terminates, which is what refreshes the spine. See `dragDropPasteFormFor`. */
  drop_paste?: DropPasteProfile | null
  /** The PTY-socket connection id currently input-owning this tab's PTY, or
   * absent when nobody does. Same id space as the `pty.owner` events' `owner`
   * field and the PTY socket's own `connected` frame id, never the events-socket
   * `X-Connection-Id`. The spine is one shared document, so it publishes the
   * identity and each client compares it against its own `ownPtyConnIds` (see
   * `sessionActiveElsewhere`). */
  input_owner?: string
  /** The raw `User-Agent` of the device behind `input_owner`, when it sent one:
   * how a page with no socket of the row names who drives it. */
  input_owner_device?: string
}

export interface TerminalView {
  id: string
  /** Who owns this terminal, tagged. Switch on it with the helpers in
   * `lib/terminalOwner.ts`, never with a two-way conditional. */
  owner: TerminalOwnerWire
  label: string
  has_output: boolean
  /** The terminal emitted PTY output within the last second (hysteresis boolean,
   * mirroring `SessionView.working`). Missing normalizes to `false`. */
  working: boolean
  /** The terminal is streaming keystroke-level input, a finer cue than `working`.
   * Missing normalizes to `false`. */
  typing: boolean
  /** The PTY-socket connection id currently input-owning this terminal's PTY,
   * or absent when nobody does. The exact mirror of `AgentTabView.input_owner`,
   * and read the same way. */
  input_owner?: string
  /** The mirror of `AgentTabView.input_owner_device`. */
  input_owner_device?: string
  /** The command running in the terminal's foreground, or null when the shell
   * itself is idle; refreshed by the engine at most every ~2s. The displayed
   * title follows it when present, falling back to `label` (`terminalTitle`). */
  foreground_cmd: string | null
  /** The terminal's manual (drag) position among all terminals, ascending: it
   * orders an agent's own terminals, and list terminals sharing a
   * `list_after`. Stamped at spawn so the default equals creation order,
   * rewritten only by a reorder. Runtime only: never persisted, and it resets
   * to creation order on restart. Missing normalizes to `0`. */
  sort_order: number
  /** RFC 3339 spawn time, immutable after spawn, in the same representation as
   * `SessionView`'s timestamps. Missing normalizes to "". */
  created_at: string
  /** RFC 3339 timestamp of the terminal's last PTY activity, falling back to the
   * spawn time when there has been none. Missing normalizes to "". */
  updated_at: string
  /** A project or standalone terminal's manual place in the agents list: the
   * agent its row sits right after in the stored agent order, null for the top
   * (and for an agent's own terminal, which is not a list row). Runtime only.
   * Missing normalizes to null. */
  list_after: string | null
  /** The row of the agents list a project or standalone terminal is a tab of,
   * and its place among the row's tabs. Absent for an agent's own terminal. */
  row?: TerminalRowPlace
}

/** Where a project or standalone terminal sits in its row. */
export interface TerminalRowPlace {
  /** The row's id, the same for the row's whole life whichever tabs close. */
  id: string
  /** This tab's place in the row, from 0; the row is named after tab 0. */
  tab_index: number
  tab_count: number
}

export interface SessionView {
  id: string
  title: string | null
  provider: string
  /** Where this agent lives and what dux may do there: a working copy dux
   * created and owns, or a folder the user already had. Tagged, so every git
   * field lives inside the managed shape and a standalone agent carries no empty
   * strings a screen could mistake for a branch. Every decision it drives goes
   * through `lib/agentWorkspace.ts`, whose switches end in `assertNever`. */
  workspace: AgentWorkspaceWire
  status: SessionStatus
  auto_reopen_enabled: boolean
  /** The pull request the agent shows: the first of `prs`. */
  pr?: PrView
  /** Every pull request the agent shows, in its order. Absent when none. */
  prs?: PrView[]
  /** The pull requests the user hid. Absent when none. */
  prs_hidden?: PrView[]
  /** The agent's own repository, once dux has read it from the agent's remote. Absent
   * until then, and always for a standalone agent. */
  own_repository?: { host: string; owner_repo: string }
  /** The open or draft pull request that would keep the branch's old name if
   * the branch were renamed. Absent when none. */
  rename_warning_pr?: number
  /** How the pull requests are ordered. */
  pr_sort?: "automatic" | "manual"
  /** Moves whenever the agent's pull requests, their order or its branch list
   * change. */
  pr_revision?: number
  /** The id of this agent's session-slot tab. Closing it hands the slot to the
   * leftmost other tab, so this pointer moves; an agent's only tab cannot be
   * closed. Read it through `isFirstTab` in `lib/agentTabs.ts` rather than
   * comparing a tab id against the session id. Missing is filled with the session
   * id, the placeholder for "the first tab, whichever it is". */
  slot_tab_id: string
  /** Whether the agent has a live provider process to ask to shut down: the
   * server's answer, from the same oracle its own teardown and the terminal UI's
   * palette gate ask. Read it through `agentIsDetachable` in
   * `lib/detachAgent.ts`, never by scanning `tabs` again. An older server omits
   * it and that helper falls back to the tab scan. */
  detachable?: boolean
  /** The agent's provider tabs in strip order, left to right, with the slot tab
   * (`slot_tab_id`) wherever the user placed it; a session always has at least
   * one, and the strip renders only when there are two or more. Missing coerces
   * to `[]` at ingestion. */
  tabs: AgentTabView[]
  has_output: boolean
  /** Hysteresis boolean: the agent emitted PTY output within the last second.
   * Drives the "working" ping-ring animation on the active status badge. */
  working: boolean
  /** Any of the agent's tabs is streaming keystroke-level input, a finer cue than
   * `working`, rolled up any-tab. Missing coerces to `false`. */
  typing: boolean
  /** Any of the agent's tabs needs attention (a permission prompt, a finished
   * turn) the user has not yet looked at, rolled up any-tab. Drives the sidebar
   * dot, the browser-tab count and the favicon dot; missing coerces to `false`. */
  needs_attention: boolean
  /** RFC 3339 / ISO 8601 creation time. Backs the sort-by-creation command. */
  created_at: string
  /** RFC 3339 / ISO 8601 last-update time. Backs the sort-by-last-update command. */
  updated_at: string
  /** The tab id the user last focused on this agent, restored when navigating
   * away and back. Null, absent, or naming a tab no longer in `tabs` means "no
   * memory": resolve it through `resolveFocusedTab` in `lib/agentTabs.ts`. An
   * explicit deep link (`#/agent/:id/tab/:t`) always wins over it. */
  last_focused_tab?: string | null
}

/** One startup-command log file, shared by both scopes of the viewer: one
 * agent's runs, and every run across a project's agents. */
export interface StartupLogEntry {
  name: string
  /** RFC 3339 last-modified time, or null when unavailable. */
  modified_at: string | null
}

/** A startup-command log file's name + full contents. */
export interface StartupLogContent {
  name: string
  content: string
}

/** One scope's startup-command log listing, newest first, with the newest file's
 * contents pre-loaded (`selected` is null when the scope has no logs yet). Both
 * scopes return this same shape, which is what lets one dialog serve both. */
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

// One project offered as a folder shortcut in the New standalone agent picker.
// Built whole by the server (`dux_core::standalone_shortcuts`), the same rows
// the terminal UI draws: the browser renders them and decides nothing. A row
// can be picked exactly when `reason` is null; `state` says which case it is.
export interface ProjectShortcutView {
  project_id: string
  name: string
  // The folder as shown, home directory collapsed by the server (the browser
  // may not be on the server's machine and never derives it).
  folder_label: string
  // The folder's absolute path on the server, where the explorer goes.
  path: string
  state:
    | "available"
    | "already_has_standalone_agent"
    | "already_has_agent"
    | "folder_missing"
  // Why the row cannot be picked, in the server's words; null when it can.
  reason: string | null
}

// The shortcut list as served: its rows, in order, and the caption under them.
export interface ProjectShortcutListView {
  caption: string
  rows: ProjectShortcutView[]
}

// A managed-worktree candidate for the "Attach worktree" flow. `adoptable` is
// false (with a `reason`) when the worktree already has an agent.
export interface ProjectWorktreeEntryView {
  worktree_path: string
  // The row LABEL: the branch when there is one, else a "detached <sha>"
  // stand-in the server invents for display.
  branch_name: string
  // The real branch, null for a detached worktree. `branch_name` cannot answer
  // "is there a branch here to delete?", so the delete confirmation reads this.
  branch: string | null
  adoptable: boolean
  reason: string | null
  // Whether the worktree holds uncommitted work (staged, unstaged or untracked).
  // Removal is forced and there is no trash, so the confirmation says so.
  dirty: boolean
  // The agent holding a non-adoptable worktree; its display name is resolved
  // client-side from the spine (`title || branch_name`).
  agent_id: string | null
  // Its removal has already begun: the agent that owned it was just deleted
  // and is still exiting, or git is removing it now. Neither adoptable nor
  // removable a second time.
  being_removed: boolean
  // What, other than the agent holding it, is using the worktree, as a
  // sentence, or null. A row its agent holds keeps its place under that agent
  // and shows this beside it.
  in_use?: string | null
}

// A left-over folder in the Worktrees manager: a worktree folder whose delete
// git finished (it no longer lists the worktree) but whose directory could not
// be removed, because something was still writing into it.
// The store builds it from the wire through `normalizeLeftover`, which fills
// the fields an older server does not send.
export interface LeftoverFolderView {
  path: string
  // The kept branches a delete can remove, by name.
  branches: string[]
  // The kept branches a delete would keep, each with why.
  undeletable: UndeletableBranchView[]
  // The provenance of the agent's branch, or null when the worktree manager's
  // own removal left the folder (its branch is then one dux created).
  branch_provenance: "created" | "attached" | "adopted" | "unknown" | null
  // What left the folder behind: an agent's delete, or the worktree
  // manager's own removal.
  left_by: "agent" | "manager"
  // Whether the row offers a delete: a folder to delete, or a kept branch a
  // delete can remove.
  offers_delete: boolean
  // What is using the folder now, as dux-core's sentence for both surfaces
  // ("In use: <reason>. Delete it once that has stopped."), or null. A row
  // with one offers no delete.
  in_use: string | null
  // False once the folder itself is gone (deleted by hand, or replaced by
  // something else) while a kept branch is still there: the row is then about
  // the branch, and a delete removes nothing at the path.
  folder_present: boolean
}

// A kept branch dux will not delete, and why: it has no recorded commit, it
// is checked out in the worktree at `path`, it moved since the folder was
// left behind, or git could not check it (`reason` is git's own words).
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

// The branch-warning classification for a candidate project path. `known` names
// the resolved default branch; `heuristic` means dux cannot confidently identify
// it. Null on the reply means the repo is already on its default branch.
export type BranchWarningView =
  | { kind: "known"; default_branch: string }
  | { kind: "heuristic" }

// How an inspected add-project candidate path classifies: "repo" (work-tree
// root), "bare" (bare root), "repo_subdir" (inside a repo or git's internal
// directory; blocked), or "plain" (not a repo; dux offers to initialize one). A
// missing kind is treated as "repo".
export type InspectKind = "repo" | "bare" | "repo_subdir" | "plain"

export interface ChangedFileView {
  status: string
  path: string
  additions: number
  deletions: number
  binary: boolean
  /** True when the repository excludes this path from diffs (`-diff` in a
   * `.gitattributes`). It has no line counts, like a binary, and unlike a
   * binary it is ordinary text the diff viewer opens, so the row must not
   * call it binary. Never true at the same time as `binary`. */
  diff_excluded: boolean
  /** Where a rename came from. Absent for every other status: the source
   * directory's listing lost an entry and nothing else on the wire says so. */
  renamed_from?: string
  /** Present only on a row standing for a whole folder: `"directory"` for a
   * folder with nothing tracked inside it (or, staged, one added whole), and
   * `"nested_repository"` for an untracked repository of its own. The row's
   * `path` is the folder with no trailing slash. Absent on a file row. */
  kind?: "directory" | "nested_repository" | "linked_worktree"
  /** How many files a `"directory"` row stands for, at any depth. Files
   * only: repositories of their own inside it are `nested_repositories`. */
  file_count?: number
  /** How many repositories of their own a `"directory"` row holds, which
   * deleting the folder keeps. Absent when there are none. */
  nested_repositories?: number
  /** How many worktrees of this same repository a `"directory"` row holds,
   * counted apart from repositories of their own. Absent when there are none. */
  linked_worktrees?: number
  /** A fingerprint of the files inside a `"directory"` row (their sizes and
   * modification times), which moves when a file inside is edited. Absent for
   * a folder too large to fingerprint. A staged folder's is taken from the
   * index (each entry's path, mode and object id). Opaque text. */
  fingerprint?: string
  /** Staged side only: repositories of their own inside a `"directory"` row
   * that staging the folder left out, so they are not in the index. They do
   * not keep the folder from folding. Absent when there are none. */
  nested_repositories_not_staged?: number
  /** Staged side only: the same, for worktrees of this repository. */
  linked_worktrees_not_staged?: number
  /** The bare repositories inside a `"directory"` row (worktree-relative
   * paths; the folder itself when it is one). To git their contents are
   * ordinary files, counted in `file_count`; a folder delete keeps them.
   * Absent when there are none. */
  bare_repositories?: string[]
  /** How many of `file_count` sit inside those bare repositories. */
  files_in_bare_repositories?: number
  /** Repositories of their own and worktrees of this repository inside a
   * `"directory"` row (on the staged side, the ones its stage left out), as
   * worktree-relative paths. Absent when there are none. */
  repositories_inside?: string[]
}

export interface ChangedFiles {
  staged: ChangedFileView[]
  unstaged: ChangedFileView[]
  /** The session id these lists belong to (the currently watched worktree), or
   * `null` when nothing is watched. The UI renders the lists only when this
   * matches the locally selected session, so one tab never shows another
   * session's files. */
  watched_session_id: string | null
}

/** Fallback xterm.js scrollback for the window before the first ViewModel
 * arrives. Must match the core `agent_scrollback_lines` default in `config.rs`. */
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

// --- /ws/events channel ----------------------------------------------------
//
// The only JSON socket. The client manages a per-connection interest set; the
// server pushes resource-change notifications plus control frames. Every frame
// is a flat object discriminated by `event`.

// Server -> client resource-change frame. `id` scopes it to one resource; `rev`
// is the monotonic per-session revision the client compares against its
// last-applied rev.
export interface ResourceEvent {
  event: string
  id?: string
  rev?: number
}

// Server -> client `/ws/events` frame: one flat shape discriminated by `event`,
// covering resource changes, the `workspace` push that carries its own value, and
// control frames. Terminal add/remove/relabel folds into `sessions.changed`;
// there is no `terminals.changed`. Fields beyond `event` are optional so one
// handler can switch on `event` and read only what that frame carries.
export interface EventsServerMessage {
  event: string
  /** Resource id (`session.changes`)
   *  OR the per-connection id (`connected`). */
  id?: string
  /** Monotonic per-session revision (`session.changes`), or the workspace
   *  document's revision (`workspace`). */
  rev?: number
  /** The whole workspace document (`workspace`): the same bytes
   *  `GET /api/v1/workspace` returns. Typed as `unknown` because the shape check
   *  belongs at the one ingestion boundary, `normalizeWorkspace`. */
  workspace?: unknown
  /** The server's run clock as the `workspace` frame was sent, which the
   *  document's verdicts are aged against (`lib/serverClock.ts`). */
  clock?: number
  /** The claiming connection's id on a `pty.owner` handover. A client compares it
   *  against its own PTY-socket connection id to decide ownership: own id = owner,
   *  foreign id = read-only placeholder. */
  owner?: string
  /** The monotonic ownership epoch on a `pty.owner` handover, reflecting true
   *  claim order. The client keeps only the highest epoch seen per pty, so a
   *  reordered broadcast cannot resurrect a stale owner. */
  epoch?: number
  /** The claiming connection's raw `User-Agent` on a `pty.owner` handover, parsed
   *  client-side into a human label for the take-over placeholder. Absent for
   *  every other event and when the claimer sent none. */
  device?: string
  /** Status correlation key (`status`/`status_cleared`); null/absent = the
   *  anonymous slot. */
  key?: string | null
  /** Status tone (`status`): "busy" | "info" | "warning" | "error". */
  tone?: string
  /** Status message (`status`). */
  message?: string
  /** The parts `message` was built from (`status`), in the `Prose` shape of
   *  `lib/prose.tsx`; absent for a plain sentence. Typed `unknown` because it is
   *  checked at the one reader, `wireProse`. */
  segments?: unknown
  /** Whether this status waits for the user instead of for a clock (`status`).
   *  Absent reads as `false`, never as "unknown, better keep it on screen". What
   *  earns it is documented on `NotifyOptions.sticky` in `lib/notify.ts`. */
  sticky?: boolean
  /** The question a status puts to the user (`status`), when it is one. Typed
   *  `unknown` because it is checked at the one reader, `readReviewCopyAsk` in
   *  `lib/store.ts`. */
  ask?: unknown
  /** Status scope (`status`): the literal `"all"` for a workspace broadcast, or
   *  `{connection: "<id>"}` for one addressed to a single connection (the
   *  serialized shape, so this is not a plain string). Read in
   *  `lib/statusRouting.ts`, where the standalone editor tab renders addressed
   *  statuses only and stays quiet for broadcasts. */
  scope?: string | { connection: string }
}

// Client -> server interest frames. Topics are opaque strings, app-wide
// ("sessions") or per-resource ("session:<id>:changes"); the server accepts both
// keys in one frame.
export interface EventsClientMessage {
  subscribe?: string[]
  unsubscribe?: string[]
}

// The `202 Accepted` body of a create the server stopped waiting on: the id of
// an operation to correlate on, matched against the `key` of `status` and
// `status_cleared` events. `null` whenever the dispatch's status carried no key
// and there is therefore nothing to correlate on; the plain project add is the
// known case.
//
// A 202 now means STILL RUNNING and nothing else. A create whose operation
// failed answers `422` with that failure's own sentence instead of waiting out
// the window, so this body never stands in for a reason the server already had.
//
// What the id names differs by path. An ordinary session create names its own
// create operation, and the create's outcome arrives under it. A from-PR create
// names the PR-LOOKUP operation instead, because the create's own operation is
// minted later: a failed lookup finals under this id, a successful one clears it
// and hands off, and the create's verdict then arrives under an id this body
// never named.
export interface AcceptedOperation {
  op_id: string | null
}

// `GET /api/v1/operations/{id}`: the record of a change, as it stands. Only the
// fields a reader here acts on. `state` is "running" or "unknown" while the
// change has no outcome yet, and "succeeded", "failed" or "partial" once it
// has; `created` names the ids the change made (projects and agents alike).
export interface OperationView {
  id: string
  state: string
  created: string[]
}
