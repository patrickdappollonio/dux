import type { AgentTabView, ClosingTabView, SessionView } from "@/lib/types"

// The numbering rule both surfaces follow, read from the fixture dux-core's own
// test reads, so every test that holds what a place names a tab holds what the
// server computes. Each case becomes agent `feat-x` whose strip holds tab `t0`,
// `t1`, … in the fixture's order; a closing tab carries the label the server
// sends for it, which is the fixture's.

interface StripTab {
  provider: string
  created_ms: number
  closing: boolean
}

export interface TabLabelCase {
  what: string
  strip: StripTab[]
  labels: string[]
}

// App typecheck has no Node types, so `node:fs` is loaded via an opaque variable
// and typed minimally here (only tests import this module). The path is read
// from this file's own place, whatever folder the tests start in.
const NODE_FS = "node:fs"
const NODE_PATH = "node:path"
const NODE_URL = "node:url"
const { readFileSync } = (await import(/* @vite-ignore */ NODE_FS)) as {
  readFileSync(path: string, encoding: "utf8"): string
}
const { dirname, join } = (await import(/* @vite-ignore */ NODE_PATH)) as {
  dirname(path: string): string
  join(...paths: string[]): string
}
const { fileURLToPath } = (await import(/* @vite-ignore */ NODE_URL)) as {
  fileURLToPath(url: string): string
}

export const TAB_LABEL_CASES = (
  JSON.parse(
    readFileSync(
      join(
        dirname(fileURLToPath(import.meta.url)),
        "../../../../dux-core/tests/fixtures/tab_labels_cross_language.json",
      ),
      "utf8",
    ),
  ) as { cases: TabLabelCase[] }
).cases

/** Agent `feat-x` with `c`'s strip, its tabs named `t0`, `t1`, … in strip order. */
export function tabLabelSession(c: TabLabelCase): SessionView {
  const tabs: AgentTabView[] = []
  const closing: ClosingTabView[] = []
  c.strip.forEach((tab, i) => {
    const id = `t${i}`
    if (tab.closing) {
      closing.push({
        id,
        provider: tab.provider,
        label: c.labels[i],
        created_at_ms: tab.created_ms,
        open_tabs_before: tabs.length,
      })
      return
    }
    tabs.push({
      id,
      provider: tab.provider,
      order: tabs.length,
      created_at_ms: tab.created_ms,
      working: false,
      typing: false,
      needs_attention: false,
      has_output: false,
      has_live_process: true,
    } as AgentTabView)
  })
  return {
    id: "s1",
    title: "feat-x",
    provider: c.strip[0].provider,
    status: "active",
    workspace: {
      kind: "managed",
      project_id: "p1",
      branch_name: "feat-x",
      initial_branch: "feat-x",
      branch_provenance: "created",
      source_branch: "main",
      worktree_path: "/work/feat-x",
    },
    slot_tab_id: tabs[0].id,
    tabs,
    closing_tabs: closing,
  } as unknown as SessionView
}

/** What each tab of `c` is named in prose, by its id. */
export function tabLabelProseNames(c: TabLabelCase): Record<string, string> {
  return Object.fromEntries(
    c.labels.map((label, i) => [`t${i}`, label.charAt(0).toUpperCase() + label.slice(1)]),
  )
}

// A strip whose closing tab `t1` is named "claude" though it is the second
// claude tab along the strip: a name counted by place would be wrong.
const ORDER_IS_NOT_CREATION = TAB_LABEL_CASES.find(
  (c) => c.what === "strip order is not creation order",
)!

/** What each tab of `closingTabNamesSession` is named in prose. */
export const CLOSING_TAB_NAMES = tabLabelProseNames(ORDER_IS_NOT_CREATION)

/** The ids of `closingTabNamesSession`'s closing tabs. */
export const CLOSING_TAB_IDS = ORDER_IS_NOT_CREATION.strip.flatMap((tab, i) =>
  tab.closing ? [`t${i}`] : [],
)

/** Agent `feat-x` whose strip's order is not its tabs' creation order, with a
 * closing tab in it. */
export function closingTabNamesSession(): SessionView {
  return tabLabelSession(ORDER_IS_NOT_CREATION)
}
