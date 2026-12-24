import type { SessionView } from "@/lib/types"

// Agent `feat-x` whose tabs `a`, `b` and `c` run one provider and were made in
// that order; `b` was closed, then `c`. A label frozen at each close under a
// rule that counts only open tabs would name both `b` and `c` "claude 2"; under
// the rule both surfaces follow they are "claude 2" and "claude 3". Every test
// that holds what a place names one of these tabs reads this one fixture.

/** What each tab is named, in prose. */
export const CLOSING_TAB_NAMES = { a: "Claude", b: "Claude 2", c: "Claude 3" } as const

/** The agent, with the closing tabs' labels as the server sends them, or with
 * none when `labels` is false, which the browser numbers by the same rule. */
export function closingTabNamesSession(labels = true): SessionView {
  const closing = (id: string, created: number, label: string) => ({
    id,
    provider: "claude",
    created_at_ms: created,
    open_tabs_before: 1,
    ...(labels ? { label } : {}),
  })
  return {
    id: "s1",
    title: "feat-x",
    provider: "claude",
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
    slot_tab_id: "a",
    tabs: [
      {
        id: "a",
        provider: "claude",
        order: 0,
        created_at_ms: 1,
        working: false,
        typing: false,
        needs_attention: false,
        has_output: false,
        has_live_process: true,
      },
    ],
    closing_tabs: [closing("b", 2, "claude 2"), closing("c", 3, "claude 3")],
  } as unknown as SessionView
}
