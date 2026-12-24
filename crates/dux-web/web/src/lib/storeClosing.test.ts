import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

// Loaded once at collection, where no test timeout applies and, with no window
// stubbed yet, the store boots nothing. Every test still imports its own fresh
// instance after `vi.resetModules`.
import "./store"

import { FakeWebSocket } from "@/test/fakeWebSocket"

vi.mock("sonner", () => {
  const toast = Object.assign(vi.fn(), {
    success: vi.fn(),
    error: vi.fn(),
    info: vi.fn(),
    warning: vi.fn(),
    loading: vi.fn(),
    dismiss: vi.fn(),
    getToasts: vi.fn(() => []),
  })
  return { toast }
})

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
    row: { id: "trow-1", open_tabs_before: before },
  }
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
  vi.stubGlobal("location", { host: "localhost:0" })
  vi.stubGlobal("localStorage", {
    getItem: () => null,
    setItem: () => {},
    removeItem: () => {},
  })
  vi.stubGlobal("window", { addEventListener: () => {} })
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

  it("opens a link to a closing tab on that tab", async () => {
    first = workspace(1, [C3], [{ ...B2, open_tabs_before: 1 }])
    vi.stubGlobal("location", { host: "localhost:0", hash: "#/agent/s1/tab/b2" })
    const mod = await loadStore()
    await vi.waitFor(() =>
      expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "agent", sessionId: "s1", tabId: "b2" }),
    )
  })
})

describe("a terminal on screen that closes", () => {
  beforeEach(() => {
    first = workspace(1, [], [], [terminal("t1", 0, 2), terminal("t2", 1, 2)])
  })

  it("shows its closing card when it closes from elsewhere", async () => {
    const mod = await loadStore()
    mod.selectTerminal("t1", { kind: "standalone" })
    push(mod, workspace(2, [], [], [terminal("t2", 0, 1)], [closingTerminal("t1", 0)]))
    expect(mod.getSnapshot().routeNotFound).toEqual({
      kind: "terminal",
      terminalId: "t1",
      owner: { kind: "standalone" },
    })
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

describe("force-stopping what is closing", () => {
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

describe("the toasts of a close", () => {
  it("are dux's busy and its one final under the close's key, and nothing of the page's own", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")
    await mod.closeTab("s1", "b2")
    mod.eventsSocket.onEvent({
      event: "status",
      key: "close-pty:b2",
      tone: "busy",
      message: "Closing the Codex tab…",
    })
    mod.eventsSocket.onEvent({
      event: "status",
      key: "close-pty:b2",
      tone: "info",
      message: "Closed the Codex tab.",
    })
    expect(vi.mocked(toast.loading).mock.calls.map((c) => (c[1] as { id: string }).id)).toEqual([
      "close-pty:b2",
    ])
    const finals = [toast.success, toast.info, toast.warning, toast.error].flatMap((fn) =>
      vi.mocked(fn).mock.calls.map((c) => (c[1] as { id?: string }).id),
    )
    expect(finals).toEqual(["close-pty:b2"])
  })

  it("show dux's answer that a tab is already closing as what it says, not as a failure", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")
    mod.eventsSocket.onEvent({
      event: "status",
      tone: "info",
      message:
        "The Codex tab is already closing: dux is waiting for its program to exit. Close it again to force-stop it now.",
    })
    expect(toast.error).not.toHaveBeenCalled()
    expect(toast.warning).not.toHaveBeenCalled()
    expect(String(vi.mocked(toast.success).mock.calls.at(-1)?.[0])).toContain("is already closing")
  })
})
