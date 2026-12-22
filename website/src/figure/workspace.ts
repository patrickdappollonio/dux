// The workspace the web UI figures render: the one the home page's terminal UI recording
// was made in (`tools/preview-env/tour/journey.js`), two projects and four stand-in agents,
// as the web UI's store would hold it at a moment of that recording. What is real is the
// SHAPES, the exact `Spine` / `Bootstrap` / `ChangedFileView` types the server sends, so a
// changed contract stops this file type-checking.

import type { Bootstrap } from "@/lib/bootstrapApi"
import type { Spine } from "@/lib/workspaceApi"
import type { ChangedFileView, ProjectView, SessionView } from "@/lib/types"

// Fixed timestamps: a build-time render must be byte-identical from one build to the
// next, so nothing here may read the clock; the components only show them as relative ages.
const CREATED = "2025-03-11T09:12:00Z"
const UPDATED = "2025-03-11T14:41:00Z"

const API = "prj-demo-api"
const WEB = "prj-demo-web"

function project(id: string, name: string): ProjectView {
  return {
    id,
    name,
    path: `/home/dev/code/${name}`,
    default_provider: "demo",
    explicit_default_provider: null,
    auto_reopen_agents: null,
    startup_command: null,
    env: {},
    current_branch: "main",
    branch_status: "clean",
    path_missing: false,
    leading_branch: "main",
    created_at: CREATED,
    terminals: [],
  }
}

/** What an agent is doing, as its tab reports it. */
export interface AgentActivity {
  working?: boolean
  needs_attention?: boolean
  typing?: boolean
}

function agent(id: string, projectId: string, activity: AgentActivity): SessionView {
  const working = !!activity.working
  const typing = !!activity.typing
  const needs_attention = !!activity.needs_attention
  return {
    id,
    title: id,
    provider: "demo",
    workspace: {
      kind: "managed",
      project_id: projectId,
      branch_name: id,
      initial_branch: id,
      branch_provenance: "created",
      source_branch: "main",
      worktree_path: `/home/dev/.local/share/dux/worktrees/${id}`,
    },
    status: "active",
    auto_reopen_enabled: true,
    terminals: [],
    slot_tab_id: id,
    tabs: [
      {
        id,
        provider: "demo",
        order: 0,
        working,
        typing,
        needs_attention,
        has_output: true,
        has_live_process: true,
      },
    ],
    has_output: true,
    working,
    typing,
    needs_attention,
    created_at: CREATED,
    updated_at: UPDATED,
    last_focused_tab: null,
  }
}

function file(
  status: string,
  path: string,
  additions: number,
  deletions: number,
  extra: Partial<ChangedFileView> = {},
): ChangedFileView {
  return { status, path, additions, deletions, binary: false, ...extra }
}

// The files each agent has changed by the end of its part, as the recording's changes pane lists them.
const RETRY_FILES = [file("M", "src/client.rs", 3, 1), file("?", "src/retry.rs", 3, 0)]
const LOGIN_FILES = [
  file("M", "src/client.rs", 4, 1),
  file("?", "migrations", 1, 0, { kind: "directory", file_count: 1 }),
  file("?", "tests/redirect.rs", 4, 0),
]

/** A moment of the recording, as far as the web UI shows it. */
export interface Moment {
  /** Milliseconds into the recording when this moment starts to hold. */
  at: number
  /** The agent the person has selected. */
  focused: "retry-budget" | "login-redirect"
  /** login-redirect is the agent whose state the recording follows. */
  login: AgentActivity
  /** The focused agent's changed files. */
  files: ChangedFileView[]
}

/**
 * Every moment the recording changes something the web UI shows, in order: retry-budget
 * finishes its edits, login-redirect comes to need the person, the selection moves to it,
 * the answer is typed, it works, its files appear, and it goes idle.
 */
export const MOMENTS: Moment[] = [
  { at: 0, focused: "retry-budget", login: { working: true }, files: [] },
  { at: 4055, focused: "retry-budget", login: { working: true }, files: RETRY_FILES },
  { at: 6822, focused: "retry-budget", login: { needs_attention: true }, files: RETRY_FILES },
  { at: 9875, focused: "login-redirect", login: { needs_attention: true }, files: [] },
  { at: 13405, focused: "login-redirect", login: { typing: true }, files: [] },
  { at: 14650, focused: "login-redirect", login: { working: true }, files: [] },
  { at: 16095, focused: "login-redirect", login: { working: true }, files: LOGIN_FILES },
  { at: 17219, focused: "login-redirect", login: {}, files: LOGIN_FILES },
]

/**
 * The moment the demo's web UI still shows, login-redirect's work done, and the time of
 * the recording whose output its terminal shows: before the recording opens a diff
 * in that pane, which the web UI would show elsewhere.
 */
export const STILL_MOMENT = MOMENTS[MOMENTS.length - 1]
export const STILL_AT = 19000

/** The workspace at `moment`, as the server would send it. */
export function spineAt(moment: Moment): Spine {
  return {
    projects: [project(API, "demo-api"), project(WEB, "demo-web")],
    sessions: [
      agent("dark-mode", WEB, { working: true }),
      agent("retry-budget", API, { working: true }),
      agent("login-redirect", WEB, moment.login),
      agent("cache-warmup", API, {}),
    ],
    terminals: [],
    sidebar: {
      groups: [
        {
          project_id: API,
          name: "demo-api",
          orphaned: false,
          path_missing: false,
          session_ids: ["retry-budget", "cache-warmup"],
        },
        {
          project_id: WEB,
          name: "demo-web",
          orphaned: false,
          path_missing: false,
          session_ids: ["dark-mode", "login-redirect"],
        },
      ],
      agentless_start: 2,
    },
  }
}

export const bootstrap: Bootstrap = {
  available_providers: ["demo"],
  macros: [],
  welcome_tips: [],
  dux_version: "development",
  randomize_agent_names_by_default: false,
  gh_available: true,
  github_integration: true,
  copy_on_select: true,
  pr_banner_position: "top",
  agent_scrollback_lines: 10000,
  show_changes_pane: true,
  always_show_tab_strip: false,
  global_env: {},
  status_clear_seconds: 6,
  agent_sort: "active",
  title: "dux",
}
