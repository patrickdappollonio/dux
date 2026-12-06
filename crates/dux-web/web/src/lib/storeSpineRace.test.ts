import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

// Loaded once at collection, where no test timeout applies and, with no window
// stubbed yet, the store boots nothing. Its first load is by far the slowest
// step in the file; left to the first test, a busy machine pushes that test
// past its timeout. Every test still imports its own fresh instance after
// `vi.resetModules`.
import "./store"

import type { Spine } from "./workspaceApi"
import { FakeWebSocket } from "@/test/fakeWebSocket"

// Exercises the `loadWorkspace` in-flight guard: two rapid
// `sessions.changed`/`projects.changed` events fire concurrent `fetchWorkspace()`s,
// and the OLDER one resolving LAST must be dropped so it can't overwrite the
// newer spine. We control resolution order with a deferred fetch double: each
// `/api/v1/workspace` call parks on a promise we resolve by hand, so the test can
// land the second (newer) fetch before the first (older) one.

function makeSpine(overrides: Partial<Spine> = {}): Spine {
  return {
    projects: [],
    sessions: [],
    sidebar: { groups: [], agentless_start: null },
    ...overrides,
  }
}

function session(id: string, projectId: string): Spine["sessions"][number] {
  return { id, project_id: projectId, terminals: [] } as unknown as Spine["sessions"][number]
}

// Pending resolvers for each in-flight `/api/v1/workspace` fetch, in call order.
let spineResolvers: ((body: Spine) => void)[] = []

// The run clock the next resolved `/api/v1/workspace` fetch answers with.
let workspaceClockHeader: string | null = null

const fetchMock = vi.fn(async (url: string, init?: { method?: string }) => {
  if (String(url).endsWith("/api/v1/terminals") && init?.method === "POST") {
    return {
      ok: true,
      status: 201,
      json: async () => ({ terminal_id: "created-t" }),
      text: async () => "",
      headers: { get: () => null },
    } as unknown as Response
  }
  if (String(url).includes("/api/v1/auth/status")) {
    return new Response(
      JSON.stringify({ password_set: false, required_here: false, signed_in: false }),
      { status: 200, headers: { "content-type": "application/json" } },
    )
  }
  const u = String(url)
  if (u.includes("/api/v1/workspace")) {
    const body = await new Promise<Spine>((resolve) => {
      spineResolvers.push(resolve)
    })
    const clock = workspaceClockHeader
    return {
      ok: true,
      status: 200,
      json: async () => body,
      text: async () => "",
      headers: { get: (name: string) => (name === "x-dux-run-clock" ? clock : null) },
    } as unknown as Response
  }
  // /api/v1/bootstrap and anything else: empty body.
  return {
    ok: true,
    status: 200,
    json: async () => ({}),
    text: async () => "",
    headers: { get: () => null },
  } as unknown as Response
})

beforeEach(() => {
  spineResolvers = []
  workspaceClockHeader = null
  vi.stubGlobal("location", { host: "localhost:0" })
  vi.stubGlobal("localStorage", {
    getItem: () => null,
    setItem: () => {},
    removeItem: () => {},
  })
  vi.stubGlobal("window", { addEventListener: () => {} })
  vi.stubGlobal("history", { go: () => {} })
  vi.stubGlobal("WebSocket", FakeWebSocket)
  vi.stubGlobal("fetch", fetchMock)
  vi.resetModules()
})

// `vi.resetModules` gives the next test a fresh store but does not stop this
// one: its app socket would keep reconnecting on real timers, and every socket
// and request it makes would land on the next test's fakes.
afterEach(async () => {
  const store = await import("./store")
  store.eventsSocket.dispose()
  vi.unstubAllGlobals()
})

async function waitForResolvers(count: number): Promise<void> {
  await vi.waitFor(() => {
    expect(spineResolvers.length).toBeGreaterThanOrEqual(count)
  })
}

describe("loadWorkspace in-flight guard", () => {
  it("drops an older spine response that resolves after a newer one", async () => {
    const mod = await import("./store")

    // Boot fires one `/api/v1/workspace` fetch; resolve it so the store settles.
    await waitForResolvers(1)
    spineResolvers[0](makeSpine({ sessions: [session("boot", "p1")] }))
    await vi.waitFor(() => {
      expect(mod.getSnapshot().spine).not.toBeNull()
    })

    // Fire two invalidations back-to-back: two concurrent fetches park.
    mod.eventsSocket.onEvent({ event: "sessions.changed" })
    mod.eventsSocket.onEvent({ event: "sessions.changed" })
    await waitForResolvers(3) // boot + two events

    // Resolve the SECOND (newer) fetch first, then the FIRST (older) one last.
    spineResolvers[2](makeSpine({ sessions: [session("new", "p1")] }))
    await vi.waitFor(() => {
      expect(mod.getSnapshot().spine?.sessions.map((s) => s.id)).toEqual(["new"])
    })
    spineResolvers[1](makeSpine({ sessions: [session("old", "p1")] }))

    // Give the older response a chance to (wrongly) apply, then assert the newer
    // spine still stands; the stale older result was discarded by the guard.
    await Promise.resolve()
    await Promise.resolve()
    expect(mod.getSnapshot().spine?.sessions.map((s) => s.id)).toEqual(["new"])
  })
})

// Each workspace fetch is held until the selection is made, so the selection
// comes first however many steps reading the reply takes.
describe("a selection made before the workspace arrives", () => {
  function agent(id: string): Spine["sessions"][number] {
    return {
      id,
      slot_tab_id: `${id}-slot`,
      tabs: [{ id: `${id}-slot` }],
    } as unknown as Spine["sessions"][number]
  }

  function terminal(id: string): Spine["terminals"][number] {
    return { id, owner: { kind: "standalone" } } as unknown as Spine["terminals"][number]
  }

  async function landWorkspace(mod: typeof import("./store"), spine: Spine): Promise<void> {
    spineResolvers[0](spine)
    await vi.waitFor(() => {
      expect(mod.getSnapshot().spine).not.toBeNull()
    })
  }

  it("keeps an agent the workspace has", async () => {
    const mod = await import("./store")
    await waitForResolvers(1)
    mod.selectSession("s1")

    await landWorkspace(mod, makeSpine({ sessions: [agent("s1")], terminals: [] }))

    expect(mod.getSnapshot().selectedSessionId).toBe("s1")
    expect(mod.getSnapshot().routeNotFound).toBeNull()
  })

  it("shows not found for an agent the workspace lacks", async () => {
    const mod = await import("./store")
    await waitForResolvers(1)
    mod.selectSession("gone")

    await landWorkspace(mod, makeSpine({ sessions: [agent("s1")], terminals: [] }))

    expect(mod.getSnapshot().routeNotFound).toEqual({ kind: "agent", sessionId: "gone" })
    expect(mod.getSnapshot().selectedSessionId).toBeNull()
  })

  it("keeps a terminal the workspace has", async () => {
    const mod = await import("./store")
    await waitForResolvers(1)
    mod.selectTerminal("t1", { kind: "standalone" })

    await landWorkspace(mod, makeSpine({ terminals: [terminal("t1")] }))

    expect(mod.getSnapshot().selectedTarget).toEqual({
      kind: "terminal",
      terminalId: "t1",
      owner: { kind: "standalone" },
    })
    expect(mod.getSnapshot().routeNotFound).toBeNull()
  })

  it("shows not found for a terminal the workspace lacks", async () => {
    const mod = await import("./store")
    await waitForResolvers(1)
    mod.selectTerminal("gone", { kind: "standalone" })

    await landWorkspace(mod, makeSpine({ terminals: [terminal("t1")] }))

    expect(mod.getSnapshot().routeNotFound).toEqual({
      kind: "terminal",
      terminalId: "gone",
      owner: { kind: "standalone" },
    })
    expect(mod.getSnapshot().selectedTarget).toBeNull()
  })

  it("shows the agent as not found for a terminal whose agent the workspace lacks", async () => {
    const mod = await import("./store")
    await waitForResolvers(1)
    mod.selectTerminal("t1", { kind: "session", sessionId: "gone" })

    await landWorkspace(mod, makeSpine({ sessions: [agent("s1")], terminals: [] }))

    expect(mod.getSnapshot().routeNotFound).toEqual({ kind: "agent", sessionId: "gone" })
    expect(mod.getSnapshot().selectedTarget).toBeNull()
  })

  it("shows the terminal as not found when its agent exists but the terminal is missing", async () => {
    const mod = await import("./store")
    await waitForResolvers(1)
    mod.selectTerminal("t1", { kind: "session", sessionId: "s1" })

    await landWorkspace(mod, makeSpine({ sessions: [agent("s1")], terminals: [] }))

    expect(mod.getSnapshot().routeNotFound).toEqual({
      kind: "terminal",
      terminalId: "t1",
      owner: { kind: "session", sessionId: "s1" },
    })
  })

  it("keeps a terminal created before the workspace arrived, which does not list it yet", async () => {
    const mod = await import("./store")
    await waitForResolvers(1)
    mod.createStandaloneTerminal()
    await vi.waitFor(() => {
      expect(mod.getSnapshot().selectedTarget).not.toBeNull()
    })

    await landWorkspace(mod, makeSpine({ terminals: [] }))

    expect(mod.getSnapshot().routeNotFound).toBeNull()
    expect(mod.getSnapshot().selectedTarget).toEqual({
      kind: "terminal",
      terminalId: "created-t",
      owner: { kind: "standalone" },
    })
  })
})

describe("the run clock reading", () => {
  // A slow boot fetch that lands after a newer push is dropped as stale, and
  // the older clock reading it carried must go with it, or every verdict's age
  // would jump back by however long the fetch took.
  it("moves only with a document that is applied", async () => {
    const mod = await import("./store")
    const clock = await import("./serverClock")
    await waitForResolvers(1)

    mod.eventsSocket.onEvent({
      event: "workspace",
      rev: 5,
      clock: 900,
      workspace: makeSpine({ rev: 5 }),
    })
    await vi.waitFor(() => {
      expect(mod.getSnapshot().spine?.rev).toBe(5)
    })

    workspaceClockHeader = "100"
    spineResolvers[0](makeSpine({ rev: 3 }))
    // Let the stale reply resolve and be dropped.
    await new Promise((r) => setTimeout(r, 20))

    expect(mod.getSnapshot().spine?.rev).toBe(5)
    expect(Math.floor(clock.runClockAgeSeconds(0) ?? 0)).toBe(900)
  })
})
