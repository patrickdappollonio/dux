import { describe, expect, it } from "vitest"

import type { SessionView, TerminalView } from "@/lib/types"

import { CLOSING_TAB_IDS, CLOSING_TAB_NAMES, closingTabNamesSession } from "@/test/closingTabNames"

import { agentStackModel } from "./agentStackModel"

function session(over: Partial<SessionView> = {}): SessionView {
  return {
    id: "s1",
    slot_tab_id: "s1",
    provider: "claude",
    status: "active",
    last_focused_tab: null,
    tabs: [
      { id: "s1", provider: "claude", order: 0, has_live_process: true },
      { id: "b2", provider: "codex", order: 1, has_live_process: true },
    ],
    ...over,
  } as unknown as SessionView
}

function terminal(id: string, sortOrder: number): TerminalView {
  return {
    id,
    owner: { kind: "session", session_id: "s1" },
    label: id,
    has_output: true,
    working: false,
    typing: false,
    foreground_cmd: null,
    sort_order: sortOrder,
    created_at: "",
    updated_at: "",
  } as TerminalView
}

type Ctx = Parameters<typeof agentStackModel>[0]
function model(over: Partial<Ctx> = {}) {
  return agentStackModel({
    target: { kind: "agent", sessionId: "s1", tabId: "s1" },
    session: session(),
    terminals: [terminal("t1", 1)],
    stackLayouts: {},
    stackTerminals: {},
    stackTabs: {},
    memory: { layout: null, view: null, terminal: null, tab: null },
    startedDormantTabs: [],
    pendingSlotTab: {},
    endedInViewTab: null,
    pendingTerminalOrder: null,
    alwaysShowTabStrip: false,
    theater: false,
    ...over,
  })
}
const dockTarget = {
  kind: "terminal" as const,
  terminalId: "t1",
  owner: { kind: "session" as const, sessionId: "s1" },
}

describe("agentStackModel", () => {
  it("lists the dock in its order, a new terminal joining at the end", () => {
    const m = model({ terminals: [terminal("t3", 7), terminal("t1", 1), terminal("t2", 4)] })
    expect(m.dock.map((t) => t.id)).toEqual(["t1", "t2", "t3"])
  })

  it("sends typing to a part on screen when the chosen one is folded away", () => {
    expect(model({ stackLayouts: { s1: "terminal" } }).typingPtyId).toBe("t1")
    expect(
      model({ target: dockTarget, stackLayouts: { s1: "agent" } }).typingPtyId,
    ).toBe("s1")
    expect(model({ stackLayouts: { s1: "split" } }).typingPtyId).toBe("s1")
  })

  it("sends typing to the dock of a stopped agent opened from its row", () => {
    const stopped = session({
      status: "detached",
      tabs: [{ id: "s1", provider: "claude", order: 0, has_live_process: false }],
    } as Partial<SessionView>)
    const m = model({ session: stopped })
    expect(m.parts.agentLiveSocket).toBe(false)
    expect(m.typingPtyId).toBe("t1")
    // Beside the dock the stopped agent's own first tab gets the short card.
    expect(m.agentCard).toBe("short")
  })

  it("names no part when nothing typeable is on screen, leaving the chosen one", () => {
    const withDormantExtra = session({
      tabs: [
        { id: "s1", provider: "claude", order: 0, has_live_process: true },
        { id: "b2", provider: "codex", order: 1, has_live_process: false },
      ],
    } as Partial<SessionView>)
    const m = model({
      session: withDormantExtra,
      target: { kind: "agent", sessionId: "s1", tabId: "b2" },
      stackLayouts: { s1: "agent" },
    })
    expect(m.typingPtyId).toBeNull()
    expect(m.chosenPtyId).toBe("b2")
  })

  it("keeps the tab this device showed on top after a reload", () => {
    expect(
      model({ target: dockTarget, memory: { layout: null, view: null, terminal: null, tab: "b2" } }).tabId,
    ).toBe("b2")
  })

  it("keeps the tab this page showed on top while typing goes to the dock, never the shared one", () => {
    const shared = session({ last_focused_tab: "b2" } as Partial<SessionView>)
    expect(model({ target: dockTarget, session: shared }).tabId).toBe("s1")
    expect(
      model({ target: dockTarget, session: shared, stackTabs: { s1: "b2" } }).tabId,
    ).toBe("b2")
    // A remembered tab that has since closed is not shown.
    expect(
      model({ target: dockTarget, stackTabs: { s1: "gone" } }).tabId,
    ).toBe("s1")
  })

  it("never starts an agent stopped beside its terminals once the last one ends", () => {
    const stopped = session({
      status: "detached",
      tabs: [{ id: "s1", provider: "claude", order: 0, has_live_process: false }],
    } as Partial<SessionView>)
    const m = model({ session: stopped, terminals: [], endedInViewTab: "s1" })
    expect(m.parts.agentLiveSocket).toBe(false)
    expect(m.agentCard).toBe("full")
  })

  it("gives a running agent's dormant extra tab its own card, not the short one", () => {
    const withDormantExtra = session({
      tabs: [
        { id: "s1", provider: "claude", order: 0, has_live_process: true },
        { id: "b2", provider: "codex", order: 1, has_live_process: false },
      ],
    } as Partial<SessionView>)
    const m = model({
      session: withDormantExtra,
      target: { kind: "agent", sessionId: "s1", tabId: "b2" },
    })
    expect(m.parts.agentLiveSocket).toBe(false)
    expect(m.agentCard).toBe("full")
  })

  it.each([
    ["the agent", { kind: "agent", sessionId: "s1", tabId: "s1" } as const, "agent", "s1"],
    ["the dock terminal", dockTarget, "terminal", "t1"],
  ] as const)(
    "maximizes %s typing goes to in theater, leaving the layout to come back to",
    (_part, target, shown, typing) => {
      const m = model({ target, theater: true, stackLayouts: { s1: "split" } })
      expect(m.layout).toBe(shown)
      expect(m.typingPtyId).toBe(typing)
      // Recorded already, so leaving theater finds the split it left.
      expect(m.openingToSettle).toBeNull()
    },
  )

  it("puts one part on a phone's screen, the one the selection names, whatever the layout", () => {
    const agent = model({ surface: "phone", stackLayouts: { s1: "split" } })
    expect(agent.view).toBe("agent")
    expect(agent.parts).toMatchObject({ agent: true, dock: false })
    expect(agent.typingPtyId).toBe("s1")
    const dock = model({ surface: "phone", target: dockTarget, stackLayouts: { s1: "split" } })
    expect(dock.view).toBe("terminals")
    expect(dock.parts).toMatchObject({ agent: false, dock: true })
    expect(dock.typingPtyId).toBe("t1")
  })

  it("gives a phone's stopped agent its full card, never the short one, and no socket while its terminals show", () => {
    const stopped = session({
      status: "detached",
      tabs: [{ id: "s1", provider: "claude", order: 0, has_live_process: false }],
    } as Partial<SessionView>)
    expect(model({ surface: "phone", session: stopped, target: dockTarget }).parts.agentLiveSocket).toBe(
      false,
    )
    const agent = model({ surface: "phone", session: stopped })
    expect(agent.parts.agentLiveSocket).toBe(false)
    expect(agent.agentCard).toBe("full")
  })

  // A new terminal is selected the moment its create answers, before the
  // workspace that lists it arrives: it is the dock's newest member until then.
  it.each(["computer", "phone"] as const)(
    "puts a selected terminal the workspace does not list yet in front of the dock on a %s",
    (surface) => {
      const fresh = { ...dockTarget, terminalId: "t9" }
      const m = model({ surface, target: fresh, stackLayouts: { s1: "split" } })
      expect(m.dock.map((t) => t.id)).toEqual(["t1", "t9"])
      expect(m.activeTerminal).toBe("t9")
      expect(m.typingPtyId).toBe("t9")
      if (surface === "phone") expect(m.view).toBe("terminals")
    },
  )
})

describe("agentStackModel with something closing", () => {
  const closingTab = { id: "c3", provider: "codex", label: "codex 2", created_at_ms: 0, open_tabs_before: 2 }

  it("shows a closing tab left on screen as its card, with no socket that would start it again", () => {
    const m = model({
      target: { kind: "agent", sessionId: "s1", tabId: "c3" },
      session: session({ closing_tabs: [closingTab] }),
      terminals: [],
    })
    expect(m.parts.agentLiveSocket).toBe(false)
    expect(m.agentCard).toBe("closing")
    expect(m.closingTab).toEqual({ id: "c3", label: "Codex 2" })
    expect(m.typingPtyId).toBeNull()
  })

  it("shows the strips while a closing terminal is the dock's only one, so it is drawn", () => {
    const m = model({
      session: session({ tabs: [{ id: "s1", provider: "claude", order: 0, has_live_process: true }] } as Partial<SessionView>),
      terminals: [],
      closingTerminals: [
        { id: "t9", owner: { kind: "session", session_id: "s1" }, label: "t9", sort_order: 1, created_at: "", updated_at: "", foreground_cmd: null },
        { id: "x", owner: { kind: "session", session_id: "s2" }, label: "x", sort_order: 1, created_at: "", updated_at: "", foreground_cmd: null },
      ],
    })
    expect(m.dockClosing.map((t) => t.id)).toEqual(["t9"])
    expect(m.stripsShown).toBe(true)
    expect(m.layout).toBe("agent")
  })

  it("counts a closing tab towards showing the tab strip", () => {
    const m = model({
      session: session({
        tabs: [{ id: "s1", provider: "claude", order: 0, has_live_process: true }],
        closing_tabs: [closingTab],
      } as Partial<SessionView>),
      terminals: [],
    })
    expect(m.stripsShown).toBe(true)
  })
})

describe("agentStackModel on a dock terminal that is closing", () => {
  const closingTarget = {
    kind: "terminal" as const,
    terminalId: "t9",
    owner: { kind: "session" as const, sessionId: "s1" },
  }
  const closingTerminals = [
    { id: "t9", owner: { kind: "session" as const, session_id: "s1" }, label: "Terminal 9", sort_order: 2, created_at: "", updated_at: "", foreground_cmd: null },
  ]

  it("keeps the agent's layout and shows the card in the dock's part, opening no socket for it", () => {
    const m = model({ target: closingTarget, closingTerminals, stackLayouts: { s1: "split" } })
    expect(m.closingTerminal).toEqual({ id: "t9", label: "Terminal 9" })
    expect(m.unlistedTerminal).toBeNull()
    expect(m.activeTerminal).toBeNull()
    expect(m.layout).toBe("split")
    expect(m.parts.dock).toBe(true)
    expect(m.parts.agent).toBe(true)
    expect(m.typingPtyId).toBe("s1")
  })

  it("puts the dock's part on screen for its card when the dock has no open terminal", () => {
    const m = model({ target: closingTarget, closingTerminals, terminals: [], stackLayouts: { s1: "agent" } })
    expect(m.layout).toBe("terminal")
    expect(m.parts.dock).toBe(true)
    expect(m.typingPtyId).toBeNull()
  })

  it("shows the terminals' part on a phone", () => {
    const m = model({ target: closingTarget, closingTerminals, surface: "phone" })
    expect(m.view).toBe("terminals")
    expect(m.parts.dock).toBe(true)
    expect(m.activeTerminal).toBeNull()
  })
})

describe("agentStackModel names a closing tab's card", () => {
  it("by the label the server sends for it", () => {
    for (const id of CLOSING_TAB_IDS) {
      const m = model({
        target: { kind: "agent", sessionId: "s1", tabId: id },
        session: closingTabNamesSession(),
        terminals: [],
      })
      expect(m.closingTab?.label).toBe(CLOSING_TAB_NAMES[id])
    }
  })
})
