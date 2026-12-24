import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

// Loaded once at collection, where no test timeout applies and, with no window
// stubbed yet, the store boots nothing. Every test still imports its own fresh
// instance after `vi.resetModules`.
import "./store"

import { CLOSING_TAB_IDS, CLOSING_TAB_NAMES, closingTabNamesSession } from "@/test/closingTabNames"
import { FakeWebSocket } from "@/test/fakeWebSocket"

vi.setConfig({ testTimeout: 20_000, hookTimeout: 20_000 })

type Tab = { id: string; provider: string }
type ClosingTab = Tab & { open_tabs_before: number }

const STANDALONE = { kind: "standalone", cwd_label: "~" } as const

function terminal(id: string, index: number, count: number) {
  return {
    id,
    owner: STANDALONE,
    label: `Terminal ${id}`,
    has_output: false,
    working: false,
    typing: false,
    foreground_cmd: null,
    sort_order: index,
    created_at: "",
    updated_at: "",
    list_after: null,
    row: { id: "trow-1", tab_index: index, tab_count: count },
  }
}

function closingTerminal(id: string, before: number) {
  return {
    id,
    owner: STANDALONE,
    label: `Terminal ${id}`,
    sort_order: 0,
    created_at: "",
    updated_at: "",
    foreground_cmd: null,
    row: { id: "trow-1", open_tabs_before: before },
  }
}

const DOCK_OWNER = { kind: "session", session_id: "s1" } as const

// A terminal of agent `feat-x`'s dock, which has no row.
function dockTerminal(id: string, sortOrder: number) {
  const { row: _row, ...rest } = terminal(id, sortOrder, 1)
  return { ...rest, owner: DOCK_OWNER } as unknown as ReturnType<typeof terminal>
}

function closingDockTerminal(id: string, sortOrder: number) {
  const { row: _row, ...rest } = closingTerminal(id, 0)
  return { ...rest, owner: DOCK_OWNER, sort_order: sortOrder } as unknown as ReturnType<
    typeof closingTerminal
  >
}

// Agent `feat-x` with its first tab `s1` and `tabs` after it, a standalone
// terminal row of `terminals`, and what is closing.
function workspace(
  rev: number,
  tabs: Tab[],
  closingTabs: ClosingTab[] = [],
  terminals: ReturnType<typeof terminal>[] = [],
  closingTerminals: ReturnType<typeof closingTerminal>[] = [],
) {
  return {
    rev,
    projects: [{ id: "p1", name: "Repo" }],
    sessions: [
      {
        id: "s1",
        title: "feat-x",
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
        tabs: [{ id: "s1", provider: "claude" }, ...tabs].map((tab, order) => ({
          ...tab,
          order,
          has_live_process: true,
        })),
        ...(closingTabs.length > 0
          ? {
              closing_tabs: closingTabs.map((t) => ({
                id: t.id,
                provider: t.provider,
                label: t.provider,
                created_at_ms: 0,
                open_tabs_before: t.open_tabs_before,
              })),
            }
          : {}),
      },
    ],
    terminals,
    ...(closingTerminals.length > 0 ? { closing_terminals: closingTerminals } : {}),
    sidebar: { groups: [] },
  }
}

const B2 = { id: "b2", provider: "codex" }
const C3 = { id: "c3", provider: "opencode" }

const json = (body: unknown, status = 200) =>
  ({
    status,
    ok: status < 400,
    json: async () => body,
    text: async () => JSON.stringify(body),
    headers: { get: () => null },
  }) as unknown as Response

let first = workspace(1, [B2, C3])
let loc: { host: string; hash: string }
let popstateListeners: (() => void)[] = []

// Back or Forward onto `hash`: the browser moves to the entry, then says so.
function traverseTo(hash: string) {
  loc.hash = hash
  for (const listener of [...popstateListeners]) listener()
}
// A close's answer, held until the test lets it go.
let closeAnswer: Promise<Response> | null = null
const deletes: string[] = []

const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
  const u = String(url)
  if (u.includes("/api/v1/auth/status")) {
    return json({ password_set: false, required_here: false, signed_in: false })
  }
  if (u.includes("/api/v1/workspace")) return json(first)
  if (init?.method === "DELETE") {
    deletes.push(u)
    if (closeAnswer !== null) return closeAnswer
  }
  return json({})
})

beforeEach(() => {
  vi.clearAllMocks()
  first = workspace(1, [B2, C3])
  closeAnswer = null
  deletes.length = 0
  loc = { host: "localhost:0", hash: "" }
  popstateListeners = []
  vi.stubGlobal("location", loc)
  vi.stubGlobal("localStorage", {
    getItem: () => null,
    setItem: () => {},
    removeItem: () => {},
  })
  vi.stubGlobal("window", {
    addEventListener: (type: string, handler: () => void) => {
      if (type === "popstate") popstateListeners.push(handler)
    },
  })
  vi.stubGlobal("history", { go: () => {}, replaceState: () => {}, pushState: () => {} })
  vi.stubGlobal("WebSocket", FakeWebSocket)
  vi.stubGlobal("fetch", fetchMock)
  vi.resetModules()
})

afterEach(async () => {
  const store = await import("./store")
  store.eventsSocket.dispose()
  vi.unstubAllGlobals()
})

type StoreModule = typeof import("./store")

async function loadStore(): Promise<StoreModule> {
  const mod = await import("./store")
  await vi.waitFor(() => {
    expect(mod.getSnapshot().spine?.sessions[0]?.tabs).toHaveLength(first.sessions[0].tabs.length)
  })
  return mod
}

function push(mod: StoreModule, doc: ReturnType<typeof workspace>) {
  mod.eventsSocket.onEvent({ event: "workspace", workspace: doc })
}

describe("an agent tab on screen that closes", () => {
  it("stays on screen while it closes from elsewhere, and its open neighbour takes over once it is gone", async () => {
    const mod = await loadStore()
    mod.selectTab("s1", "b2")
    push(mod, workspace(2, [C3], [{ ...B2, open_tabs_before: 1 }]))
    expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "agent", sessionId: "s1", tabId: "b2" })

    push(mod, workspace(3, [C3]))
    expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "agent", sessionId: "s1", tabId: "c3" })
  })

  it("moves on at once when this page closed it, even before dux answers", async () => {
    const mod = await loadStore()
    mod.selectTab("s1", "b2")
    let answer!: (r: Response) => void
    closeAnswer = new Promise((resolve) => (answer = resolve))
    const closed = mod.closeTab("s1", "b2")
    push(mod, workspace(2, [C3], [{ ...B2, open_tabs_before: 1 }]))
    expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "agent", sessionId: "s1", tabId: "c3" })
    answer(json({ promoted: null }))
    await closed
  })

  it("opens a link to a closing tab on that tab and keeps it there while it closes", async () => {
    first = workspace(1, [C3], [{ ...B2, open_tabs_before: 1 }])
    loc.hash = "#/agent/s1/tab/b2"
    const mod = await loadStore()
    await vi.waitFor(() =>
      expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "agent", sessionId: "s1", tabId: "b2" }),
    )
    push(mod, workspace(2, [C3], [{ ...B2, open_tabs_before: 1 }]))
    expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "agent", sessionId: "s1", tabId: "b2" })
  })

  it("shows a tab this page closed on its card when Back returns to it, until it is gone", async () => {
    const mod = await loadStore()
    mod.selectTab("s1", "b2")
    const closed = mod.closeTab("s1", "b2")
    push(mod, workspace(2, [C3], [{ ...B2, open_tabs_before: 1 }]))
    await closed
    expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "agent", sessionId: "s1", tabId: "c3" })

    traverseTo("#/agent/s1/tab/b2")
    expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "agent", sessionId: "s1", tabId: "b2" })
    push(mod, workspace(3, [C3], [{ ...B2, open_tabs_before: 1 }]))
    expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "agent", sessionId: "s1", tabId: "b2" })

    push(mod, workspace(4, [C3]))
    expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "agent", sessionId: "s1", tabId: "c3" })
  })
})

describe("a terminal on screen that closes", () => {
  beforeEach(() => {
    first = workspace(1, [], [], [terminal("t1", 0, 2), terminal("t2", 1, 2)])
  })

  it("stays on screen in its row while it closes from elsewhere, and the row's other tab takes over once it is gone", async () => {
    const mod = await loadStore()
    mod.selectTerminal("t1", { kind: "standalone" })
    push(mod, workspace(2, [], [], [terminal("t2", 0, 1)], [closingTerminal("t1", 0)]))
    expect(mod.getSnapshot().routeNotFound).toBeNull()
    expect(mod.getSnapshot().selectedTarget).toEqual({
      kind: "terminal",
      terminalId: "t1",
      owner: { kind: "standalone" },
    })

    push(mod, workspace(3, [], [], [terminal("t2", 0, 1)]))
    expect(mod.getSnapshot().routeNotFound).toBeNull()
    expect(mod.getSnapshot().selectedTarget).toMatchObject({ kind: "terminal", terminalId: "t2" })
  })

  it("lands on the list once a row whose every tab closed from elsewhere is gone", async () => {
    first = workspace(1, [], [], [terminal("t1", 0, 1)])
    const mod = await loadStore()
    mod.selectTerminal("t1", { kind: "standalone" })
    push(mod, workspace(2, [], [], [], [closingTerminal("t1", 0)]))
    expect(mod.getSnapshot().selectedTarget).toMatchObject({ kind: "terminal", terminalId: "t1" })

    push(mod, workspace(3, [], [], []))
    expect(mod.getSnapshot().routeNotFound).toBeNull()
    expect(mod.getSnapshot().selectedTarget).toBeNull()
  })

  it("opens a link to a closing terminal on it and keeps it there while it closes", async () => {
    first = workspace(1, [], [], [terminal("t2", 0, 1)], [closingTerminal("t1", 0)])
    loc.hash = "#/terminal/t1"
    const mod = await loadStore()
    await vi.waitFor(() =>
      expect(mod.getSnapshot().selectedTarget).toMatchObject({ kind: "terminal", terminalId: "t1" }),
    )
    expect(mod.getSnapshot().routeNotFound).toBeNull()
    push(mod, workspace(2, [], [], [terminal("t2", 0, 1)], [closingTerminal("t1", 0)]))
    expect(mod.getSnapshot().selectedTarget).toMatchObject({ kind: "terminal", terminalId: "t1" })
  })

  it("shows a terminal this page closed on its card when Back returns to it", async () => {
    const mod = await loadStore()
    mod.selectTerminal("t1", { kind: "standalone" })
    const closed = mod.deleteTerminal("t1")
    push(mod, workspace(2, [], [], [terminal("t2", 0, 1)], [closingTerminal("t1", 0)]))
    await closed
    expect(mod.getSnapshot().selectedTarget).toMatchObject({ kind: "terminal", terminalId: "t2" })

    traverseTo("#/terminal/t1")
    expect(mod.getSnapshot().selectedTarget).toMatchObject({ kind: "terminal", terminalId: "t1" })
    push(mod, workspace(3, [], [], [terminal("t2", 0, 1)], [closingTerminal("t1", 0)]))
    expect(mod.getSnapshot().selectedTarget).toMatchObject({ kind: "terminal", terminalId: "t1" })
  })

  it("moves to the row's other tab when this page closed it", async () => {
    const mod = await loadStore()
    mod.selectTerminal("t1", { kind: "standalone" })
    const closed = mod.deleteTerminal("t1")
    push(mod, workspace(2, [], [], [terminal("t2", 0, 1)], [closingTerminal("t1", 0)]))
    await closed
    expect(mod.getSnapshot().routeNotFound).toBeNull()
    expect(mod.getSnapshot().selectedTarget).toMatchObject({ kind: "terminal", terminalId: "t2" })
  })
})

describe("a dock terminal on screen that closes from elsewhere", () => {
  const dock = { kind: "session", sessionId: "s1" } as const

  it("stays on screen in its agent's pane, and its dock neighbour takes over once it is gone", async () => {
    first = workspace(1, [], [], [dockTerminal("d1", 0), dockTerminal("d2", 1)])
    const mod = await loadStore()
    mod.selectTerminal("d1", dock)
    push(mod, workspace(2, [], [], [dockTerminal("d2", 1)], [closingDockTerminal("d1", 0)]))
    expect(mod.getSnapshot().routeNotFound).toBeNull()
    expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "terminal", terminalId: "d1", owner: dock })

    push(mod, workspace(3, [], [], [dockTerminal("d2", 1)]))
    expect(mod.getSnapshot().routeNotFound).toBeNull()
    expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "terminal", terminalId: "d2", owner: dock })
  })

  it("lands back on the agent once it is gone when the dock had no other", async () => {
    first = workspace(1, [], [], [dockTerminal("d1", 0)])
    const mod = await loadStore()
    mod.selectTerminal("d1", dock)
    push(mod, workspace(2, [], [], [], [closingDockTerminal("d1", 0)]))
    expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "terminal", terminalId: "d1", owner: dock })

    push(mod, workspace(3, [], [], []))
    expect(mod.getSnapshot().routeNotFound).toBeNull()
    expect(mod.getSnapshot().selectedTarget).toMatchObject({ kind: "agent", sessionId: "s1" })
  })
})

describe("a terminal on screen that this page closes", () => {
  it("moves to the row's other tab at once, even before dux answers", async () => {
    first = workspace(1, [], [], [terminal("t1", 0, 2), terminal("t2", 1, 2)])
    const mod = await loadStore()
    mod.selectTerminal("t1", { kind: "standalone" })
    let answer!: (r: Response) => void
    closeAnswer = new Promise((resolve) => (answer = resolve))
    const closed = mod.deleteTerminal("t1")
    push(mod, workspace(2, [], [], [terminal("t2", 0, 1)], [closingTerminal("t1", 0)]))
    expect(mod.getSnapshot().selectedTarget).toMatchObject({ kind: "terminal", terminalId: "t2" })
    answer(json({}, 202))
    await closed
  })

  it("moves to its dock neighbour at once, even before dux answers", async () => {
    const dock = { kind: "session", sessionId: "s1" } as const
    first = workspace(1, [], [], [dockTerminal("d1", 0), dockTerminal("d2", 1)])
    const mod = await loadStore()
    mod.selectTerminal("d1", dock)
    let answer!: (r: Response) => void
    closeAnswer = new Promise((resolve) => (answer = resolve))
    const closed = mod.deleteTerminal("d1")
    push(mod, workspace(2, [], [], [dockTerminal("d2", 1)], [closingDockTerminal("d1", 0)]))
    expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "terminal", terminalId: "d2", owner: dock })
    answer(json({}, 202))
    await closed
  })
})

describe("a phone's dock whose every terminal is closing", () => {
  it("is reached from the agent by the part switch, on a closing terminal's card", async () => {
    first = workspace(1, [], [], [], [closingDockTerminal("d1", 0)])
    const mod = await loadStore()
    mod.selectTab("s1", "s1")
    mod.switchPhonePart("s1")
    expect(mod.getSnapshot().selectedTarget).toEqual({
      kind: "terminal",
      terminalId: "d1",
      owner: { kind: "session", sessionId: "s1" },
    })
  })
})

describe("a phone's dock with an open terminal and a closing one", () => {
  it("is reached from the agent by the part switch on the open one, though the closing one was shown last", async () => {
    first = workspace(1, [], [], [dockTerminal("t1", 0)], [closingDockTerminal("d1", 1)])
    const mod = await loadStore()
    const dock = { kind: "session", sessionId: "s1" } as const
    mod.selectTerminal("d1", dock)
    mod.selectTab("s1", "s1")
    mod.switchPhonePart("s1")
    expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "terminal", terminalId: "t1", owner: dock })
  })
})

describe("a layout change while a closing dock terminal's card is on screen", () => {
  it("sends typing where the drawn stack sends it: to the agent's tab, since the card takes none", async () => {
    first = workspace(1, [], [], [dockTerminal("t1", 0)], [closingDockTerminal("d1", 1)])
    const mod = await loadStore()
    const dock = { kind: "session", sessionId: "s1" } as const
    mod.selectTerminal("d1", dock)
    mod.setStackLayout("s1", "terminal")
    expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "terminal", terminalId: "d1", owner: dock })
    mod.setStackLayout("s1", "split")
    expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "agent", sessionId: "s1", tabId: "s1" })
  })
})

describe("force-stopping what is closing", () => {
  it("notes a whole row's tabs when its confirmation opens", async () => {
    first = workspace(1, [], [], [terminal("t2", 0, 1)], [closingTerminal("t1", 0)])
    const mod = await loadStore()
    mod.openForceStopClosing({ kind: "row", rowId: "trow-1" })
    expect(mod.getSnapshot().forceStopClosingTarget).toEqual({
      kind: "row",
      rowId: "trow-1",
      rowTabs: ["t1", "t2"],
    })
  })

  it("asks dux to force-stop a closing tab, terminal or row", async () => {
    first = workspace(1, [C3], [{ ...B2, open_tabs_before: 1 }], [], [closingTerminal("t1", 0)])
    const mod = await loadStore()
    await mod.forceStopClosing({ kind: "tab", sessionId: "s1", tabId: "b2" })
    await mod.forceStopClosing({ kind: "terminal", terminalId: "t1" })
    await mod.forceStopClosing({ kind: "row", rowId: "trow-1" })
    expect(deletes.map((u) => u.replace(/^https?:\/\/[^/]+/, ""))).toEqual([
      "/api/v1/sessions/s1/tabs/b2?force_stop=true",
      "/api/v1/terminals/t1?force_stop=true",
      "/api/v1/terminal-rows/trow-1?force_stop=true",
    ])
  })

  it("closes a row's open tabs and force-stops its closing ones only when told to", async () => {
    first = workspace(1, [], [], [terminal("t2", 0, 1)], [closingTerminal("t1", 0)])
    const mod = await loadStore()
    await mod.deleteTerminalRow("trow-1", null, true)
    await mod.deleteTerminalRow("trow-1")
    expect(deletes.map((u) => u.replace(/^https?:\/\/[^/]+/, ""))).toEqual([
      "/api/v1/terminal-rows/trow-1?force_stop=true",
      "/api/v1/terminal-rows/trow-1",
    ])
  })
})

describe("the names a close's answers give a closing tab", () => {
  it("name it by the label the server sent when dux no longer knows it", async () => {
    const mod = await loadStore()
    push(mod, {
      ...workspace(2, []),
      sessions: [closingTabNamesSession()],
    } as unknown as ReturnType<typeof workspace>)
    closeAnswer = Promise.resolve({
      ok: false,
      status: 404,
      text: async () => JSON.stringify({ error: "unknown", message: "no such tab" }),
      headers: {
        get: (name: string) =>
          name === "x-dux-reason" ? "unknown" : name === "x-dux-subject" ? "tab" : null,
      },
    } as unknown as Response)
    const answer = await mod.forceStopClosing({ kind: "tab", sessionId: "s1", tabId: CLOSING_TAB_IDS[0] })
    expect(answer.kind).toBe("gone")
    const message = answer.kind === "gone" ? answer.message : null
    expect(message?.map((seg) => (typeof seg === "string" ? seg : seg.name)).join("")).toBe(
      `The tab ${CLOSING_TAB_NAMES[CLOSING_TAB_IDS[0]]} no longer exists, so nothing was done.`,
    )
  })
})

describe("who drives a row whose every tab is closing", () => {
  it("is read off its closing tabs, which name the driver", async () => {
    const mod = await loadStore()
    const state = {
      ...mod.getSnapshot(),
      spine: {
        ...mod.getSnapshot().spine!,
        terminals: [],
        closing_terminals: [
          {
            ...closingTerminal("t1", 0),
            input_owner: "conn-other",
            input_owner_device: "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X)",
          },
        ],
      },
    }
    expect(mod.terminalActiveElsewhere(state, "t1")).toBe(true)
    expect(mod.rowDriverLabel(state, { terminalId: "t1" })).not.toBeNull()
  })
})
