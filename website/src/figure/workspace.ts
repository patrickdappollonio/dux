// The workspace the web UI figures render: the one the home page's terminal UI recording
// was made in (`tools/preview-env/tour/journey.js`), two projects and four stand-in agents,
// as the web UI's store would hold it at a moment of that recording. What is real is the
// SHAPES, the exact `Spine` / `Bootstrap` / `ChangedFileView` types the server sends, so a
// changed contract stops this file type-checking.

import type { Bootstrap } from "@/lib/bootstrapApi"
import type { Spine } from "@/lib/workspaceApi"
import type { ChangedFileView, ProjectView, SessionView } from "@/lib/types"

import tourData from "../data/tour.json"
import {
  cutProblem,
  diffOpensAt,
  momentTimes,
  OUTPUT_CUT,
  PHONE_OUTPUT_CUT,
  type AgentState,
  type Expectation,
} from "../lib/recordingMoments"
import type { Tour } from "../lib/tour"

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
  /** Milliseconds into the recording when this moment starts to hold; found in the recording, never written here. */
  at: number
  /** The agent the person has selected. */
  focused: "retry-budget" | "login-redirect"
  /** login-redirect is the agent whose state the recording follows. */
  login: AgentActivity
  /** The focused agent's changed files. */
  files: ChangedFileView[]
}

type MomentScript = Omit<Moment, "at">

/**
 * Every moment the recording changes something the web UI shows, in order: retry-budget
 * finishes its edits, login-redirect comes to need the person, the selection moves to it,
 * the answer is typed, it works, its files appear, and it goes idle. A moment is what the
 * recording's screen shows then (`expectationOf`), and its time is where the recording first shows it.
 */
const SCRIPT: MomentScript[] = [
  { focused: "retry-budget", login: { working: true }, files: [] },
  { focused: "retry-budget", login: { working: true }, files: RETRY_FILES },
  { focused: "retry-budget", login: { needs_attention: true }, files: RETRY_FILES },
  { focused: "login-redirect", login: { needs_attention: true }, files: [] },
  { focused: "login-redirect", login: { typing: true }, files: [] },
  { focused: "login-redirect", login: { working: true }, files: [] },
  { focused: "login-redirect", login: { working: true }, files: LOGIN_FILES },
  { focused: "login-redirect", login: {}, files: LOGIN_FILES },
]

const stateOf = (session: SessionView): AgentState =>
  session.needs_attention ? "Needs you" : session.typing ? "Typing" : session.working ? "Working" : "Idle"

/** What the recording's screen shows when the web UI shows `moment`: the same agents, states, selection and files. */
export function expectationOf(moment: MomentScript): Expectation {
  const spine = spineAt(moment)
  return {
    focused: moment.focused,
    roster: spine.sessions.map((session) => ({
      agent: session.id,
      project: spine.projects.find((p) => "project_id" in session.workspace && p.id === session.workspace.project_id)!.name,
      state: stateOf(session),
    })),
    // A folder row's line counts are not printed: the recording shows its file count instead.
    files: moment.files.map((f) =>
      f.file_count !== undefined
        ? { status: f.status, path: f.path, additions: 0, deletions: 0, files: f.file_count }
        : { status: f.status, path: f.path, additions: f.additions, deletions: f.deletions },
    ),
  }
}

const recording = tourData as unknown as Tour
const times = momentTimes(recording, SCRIPT.map(expectationOf))

/** The moments with the times the recording shows them at. */
export const MOMENTS: Moment[] = SCRIPT.map((moment, i) => ({ ...moment, at: times[i] }))

/**
 * When the recording turns its centre pane into a diff, which the web UI would show
 * elsewhere: its terminals keep the output from before it.
 */
export const DIFF_AT = diffOpensAt(recording, MOMENTS[MOMENTS.length - 1].at)

/**
 * The moment the demo's web UI still shows, login-redirect's work done, and the time of
 * the recording whose output its terminal shows: the last before the diff.
 */
export const STILL_MOMENT = MOMENTS[MOMENTS.length - 1]
export const STILL_AT = DIFF_AT - 1

// The panes the output is cut from must be where the cuts say, or the windows would show
// a stripe of the pane's border or lose a column of text.
for (const [name, cut, whole] of [
  ["the web UI's output", OUTPUT_CUT, true],
  ["the phone's output", PHONE_OUTPUT_CUT, false],
] as const) {
  const problem = cutProblem(recording, cut, whole, STILL_AT)
  if (problem) throw new Error(`${name} is cut from the wrong place in the recording: ${problem}`)
}

/** The workspace at `moment`, as the server would send it. */
export function spineAt(moment: MomentScript): Spine {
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
  drag_selects_text: true,
  pr_banner_position: "top",
  agent_scrollback_lines: 10000,
  show_changes_pane: true,
  always_show_tab_strip: false,
  global_env: {},
  status_clear_seconds: 6,
  agent_sort: "active",
  title: "dux",
}
