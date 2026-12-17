import { describe, expect, it } from "vitest"
import {
  attentionCall,
  attentionCount,
  attentionCountForSurface,
  formatTabTitle,
} from "./attention"
import type { SessionView } from "./types"

function session(id: string, needs_attention: boolean): SessionView {
  return {
    id,
    workspace: {
      kind: "managed",
      project_id: "p1",
      branch_name: "b",
      initial_branch: "b",
      branch_provenance: "created",
      source_branch: "main",
      worktree_path: "/tmp/w",
    },
    title: null,
    provider: "claude",
    status: "active",
    auto_reopen_enabled: false,
    terminals: [],
    tabs: [],
    has_output: true,
    working: false,
    needs_attention,
    slot_tab_id: id,
    created_at: "",
    updated_at: "",
  } as SessionView
}

describe("attentionCount", () => {
  it("counts an agent whose failed turn nobody has looked at, once", () => {
    const failed = { ...session("f", false), turn_failed: true, turn_failed_unseen: true }
    const seen = { ...session("s", false), turn_failed: true }
    const both = { ...session("b", true), turn_failed: true, turn_failed_unseen: true }
    expect(attentionCount([failed, seen, both])).toBe(2)
  })

  it("dots the favicon cyan when any agent needs you, else red for a failure", () => {
    const failed = { ...session("f", false), turn_failed: true, turn_failed_unseen: true }
    expect(attentionCall([session("a", false)])).toBeNull()
    expect(attentionCall([failed])).toBe("failed")
    expect(attentionCall([failed, session("n", true)])).toBe("needs_you")
  })

  it("counts only flagged sessions", () => {
    expect(attentionCount([])).toBe(0)
    expect(
      attentionCount([session("a", false), session("b", false)]),
    ).toBe(0)
    expect(
      attentionCount([
        session("a", true),
        session("b", false),
        session("c", true),
      ]),
    ).toBe(2)
  })
})

describe("attentionCountForSurface", () => {
  const flagged = [session("a", true), session("b", true), session("c", false)]

  it("counts flagged sessions on the workspace surface", () => {
    expect(attentionCountForSurface(flagged, false)).toBe(2)
    expect(attentionCountForSurface([], false)).toBe(0)
  })

  it("is always zero in the standalone editor tab", () => {
    expect(attentionCountForSurface(flagged, true)).toBe(0)
    expect(attentionCountForSurface([], true)).toBe(0)
  })
})

describe("formatTabTitle", () => {
  it("leaves the title bare at zero", () => {
    expect(formatTabTitle("dux @ laptop", 0)).toBe("dux @ laptop")
  })

  it("prefixes the count when above zero", () => {
    expect(formatTabTitle("dux @ laptop", 2)).toBe("(2) dux @ laptop")
    expect(formatTabTitle("dux", 1)).toBe("(1) dux")
  })
})
