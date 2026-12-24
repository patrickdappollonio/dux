import { describe, expect, it } from "vitest"

import {
  closingListRows,
  drawnAgentTabs,
  drawnDock,
  drawnRowTabs,
  stripLabels,
  withClosingRows,
} from "./closing"
import type {
  AgentTabView,
  ClosingTabView,
  ClosingTerminalView,
  TerminalView,
} from "./types"

function live(id: string, over: Partial<TerminalView> = {}): TerminalView {
  return {
    id,
    owner: { kind: "standalone", cwd_label: "~" },
    label: `Terminal ${id}`,
    has_output: false,
    working: false,
    typing: false,
    foreground_cmd: null,
    sort_order: 0,
    created_at: "2026-07-17T12:00:00Z",
    updated_at: "2026-07-17T12:00:00Z",
    list_after: null,
    ...over,
  }
}

function closing(id: string, over: Partial<ClosingTerminalView> = {}): ClosingTerminalView {
  return {
    id,
    owner: { kind: "standalone", cwd_label: "~" },
    label: `Terminal ${id}`,
    sort_order: 0,
    created_at: "2026-07-17T11:00:00Z",
    ...over,
  }
}

function tab(id: string, provider = "claude", created = 0): AgentTabView {
  return {
    id,
    provider,
    order: 0,
    created_at_ms: created,
    working: false,
    typing: false,
    needs_attention: false,
    has_output: false,
    has_live_process: true,
  }
}

function closingTab(id: string, before: number, provider = "claude", created = 0): ClosingTabView {
  return { id, provider, label: provider, created_at_ms: created, open_tabs_before: before }
}

const ids = (drawn: readonly { kind: string; item: { id: string } }[]) =>
  drawn.map((d) => (d.kind === "closing" ? `(${d.item.id})` : d.item.id))

describe("drawnAgentTabs", () => {
  it("draws each closing tab before the open tab at its count, or last", () => {
    const drawn = drawnAgentTabs(
      [tab("a"), tab("b"), tab("c")],
      [closingTab("x", 0), closingTab("y", 2), closingTab("z", 7)],
    )
    expect(ids(drawn)).toEqual(["(x)", "a", "b", "(y)", "c", "(z)"])
  })

  it("keeps two closing tabs at one place in the order the server lists them", () => {
    expect(ids(drawnAgentTabs([tab("a")], [closingTab("x", 1), closingTab("y", 1)]))).toEqual([
      "a",
      "(x)",
      "(y)",
    ])
  })
})

describe("drawnRowTabs", () => {
  it("draws a closing tab of the row at its place among the open tabs", () => {
    const drawn = drawnRowTabs(
      [live("a"), live("b")],
      [closing("x", { row: { id: "trow-1", open_tabs_before: 1 } })],
    )
    expect(ids(drawn)).toEqual(["a", "(x)", "b"])
  })
})

describe("drawnDock", () => {
  it("draws a closing terminal of the dock where its manual order puts it", () => {
    const drawn = drawnDock(
      [live("a", { sort_order: 1 }), live("c", { sort_order: 5 })],
      [closing("b", { sort_order: 3 }), closing("d", { sort_order: 9 })],
    )
    expect(ids(drawn)).toEqual(["a", "(b)", "c", "(d)"])
  })
})

describe("closingListRows", () => {
  const row = (id: string, before = 0) => ({ row: { id, open_tabs_before: before } })

  it("gives a row whose every tab is closing one entry, named after its first closing tab", () => {
    const rows = closingListRows(
      [
        closing("x", { ...row("trow-1"), label: "Terminal 1", sort_order: 4, list_after: "s1" }),
        closing("y", { ...row("trow-1"), label: "Terminal 2", sort_order: 6 }),
      ],
      [],
    )
    expect(rows).toHaveLength(1)
    expect(rows[0]).toMatchObject({
      id: "x",
      label: "Terminal 1",
      sort_order: 4,
      list_after: "s1",
      working: false,
      typing: false,
      updated_at: "2026-07-17T11:00:00Z",
      row: { id: "trow-1", tab_index: 0, tab_count: 0 },
    })
  })

  it("gives no entry to a row that still has an open tab, nor to an agent's own terminal", () => {
    const rows = closingListRows(
      [
        closing("x", row("trow-1")),
        closing("own", { owner: { kind: "session", session_id: "s1" } }),
      ],
      [live("a", { row: { id: "trow-1", tab_index: 0, tab_count: 1 } })],
    )
    expect(rows).toEqual([])
  })
})

describe("withClosingRows", () => {
  it("puts a closing row among the list's rows by its manual order", () => {
    const merged = withClosingRows(
      [live("a", { sort_order: 1 }), live("c", { sort_order: 5 })],
      [live("b", { sort_order: 3 })],
    )
    expect(merged.map((t) => t.id)).toEqual(["a", "b", "c"])
  })
})

describe("stripLabels", () => {
  // Open tabs keep the numbers they had while the tab closed before them is
  // still drawn, so no open pill takes the closing one's name beside it.
  it("numbers the open tabs as if the closing ones were still open", () => {
    const labels = stripLabels(
      [tab("b", "claude", 2), tab("c", "claude", 3)],
      [closingTab("a", 0, "claude", 1)],
    )
    expect(labels).toEqual({ open: ["claude 2", "claude 3"], closing: ["claude"] })
  })

  it("gives two tabs closed one after the other different names", () => {
    const labels = stripLabels(
      [tab("c", "claude", 3)],
      [closingTab("a", 0, "claude", 1), { ...closingTab("b", 0, "claude", 2), label: "claude" }],
    )
    expect(labels.closing).toEqual(["claude", "claude 2"])
    expect(labels.open).toEqual(["claude 3"])
  })
})
