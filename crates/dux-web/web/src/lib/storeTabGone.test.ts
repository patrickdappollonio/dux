import { renderToStaticMarkup } from "react-dom/server"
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

// Agent `feat-x` with its first tab (claude) and a second tab (codex, `b2`).
function workspace(rev: number, tabs: { id: string; provider: string }[]) {
  return {
    rev,
    projects: [{ id: "p1", name: "Repo" }],
    sessions: [
      {
        id: "s1",
        title: "feat-x",
        workspace: {
          kind: "managed",
          project_id: "p1",
          branch_name: "feat-x",
          initial_branch: "feat-x",
          branch_provenance: "created",
          source_branch: "main",
          worktree_path: "/work/feat-x",
        },
        terminals: [],
        tabs: tabs.map((tab, order) => ({ ...tab, order, has_live_process: true })),
      },
    ],
    sidebar: { groups: [] },
  }
}

const BOTH_TABS = [
  { id: "s1", provider: "claude" },
  { id: "b2", provider: "codex" },
]

const json = (body: unknown) =>
  ({
    status: 200,
    ok: true,
    json: async () => body,
    text: async () => JSON.stringify(body),
    headers: { get: () => null },
  }) as unknown as Response

const fetchMock = vi.fn(async (url: string) => {
  const u = String(url)
  if (u.includes("/api/v1/auth/status")) {
    return json({ password_set: false, required_here: false, signed_in: false })
  }
  if (u.includes("/api/v1/workspace")) return json(workspace(1, BOTH_TABS))
  return json({})
})

beforeEach(() => {
  vi.clearAllMocks()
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

afterEach(async () => {
  const store = await import("./store")
  store.eventsSocket.dispose()
  vi.unstubAllGlobals()
})

type StoreModule = typeof import("./store")

async function loadStoreWithBothTabs(): Promise<StoreModule> {
  const mod = await import("./store")
  await vi.waitFor(() => {
    expect(mod.getSnapshot().spine?.sessions[0]?.tabs).toHaveLength(2)
  })
  return mod
}

// The server drops the tab from the workspace before the PTY socket gives up.
function dropSecondTab(mod: StoreModule) {
  mod.eventsSocket.onEvent({
    event: "workspace",
    workspace: workspace(2, [{ id: "s1", provider: "claude" }]),
  })
}

function launchFailed(mod: StoreModule, tabId = "b2") {
  mod.eventsSocket.onEvent({
    event: "status",
    key: `tab-launch-${tabId}`,
    tone: "warning",
    message: "Tab launch failed for feat-x: CLI tool codex not found on PATH.",
  })
}

// dux keys more than failures by the tab: a reconnect that worked, a start it refused.
function launchStatusThatIsNotAFailure(mod: StoreModule, message: string) {
  mod.eventsSocket.onEvent({
    event: "status",
    key: "tab-launch-b2",
    tone: "info",
    message,
  })
}

async function goneToasts(): Promise<string[]> {
  const { toast } = await import("sonner")
  return vi
    .mocked(toast.error)
    .mock.calls.map(([message]) => renderToStaticMarkup(message as never))
}

describe("a tab's socket finding its tab gone", () => {
  it("says nothing more when the tab went because its launch failed", async () => {
    const mod = await loadStoreWithBothTabs()
    dropSecondTab(mod)
    launchFailed(mod)
    mod.handleTabGone("s1", "b2")
    expect(await goneToasts()).toEqual([])
  })

  it("takes its notice back when the launch failure is reported after it", async () => {
    const mod = await loadStoreWithBothTabs()
    const { toast } = await import("sonner")
    dropSecondTab(mod)
    mod.handleTabGone("s1", "b2")
    const raised = vi.mocked(toast.error).mock.calls.at(-1)?.[1] as { id?: string }
    expect(raised?.id).toBeTruthy()
    launchFailed(mod)
    expect(toast.dismiss).toHaveBeenCalledWith(raised.id)
  })

  it("names the tab and its agent when another device closed it", async () => {
    const mod = await loadStoreWithBothTabs()
    dropSecondTab(mod)
    mod.handleTabGone("s1", "b2")
    const [toast] = await goneToasts()
    expect(toast).toContain("<code")
    expect(toast).toMatch(/Codex<\/code>/)
    expect(toast).toMatch(/feat-x<\/code>/)
  })

  it("says what to do next when another device closed the tab", async () => {
    const mod = await loadStoreWithBothTabs()
    dropSecondTab(mod)
    mod.handleTabGone("s1", "b2")
    const [toast] = await goneToasts()
    expect(toast).toContain("Carry on in one of the agent")
    expect(toast).toContain("other tabs, or open a new one.")
  })

  it.each([
    ["a reconnect that worked", "Reconnected to feat-x."],
    ["a refusal to start the tab", "The tab is being restarted after its working copy was recreated."],
  ])("still tells a tab closed elsewhere after %s under its key", async (_what, message) => {
    const mod = await loadStoreWithBothTabs()
    dropSecondTab(mod)
    launchStatusThatIsNotAFailure(mod, message)
    mod.handleTabGone("s1", "b2")
    expect(await goneToasts()).toHaveLength(1)
  })

  // dux refuses to start, by opening it, a tab whose last run failed, under the
  // tab's `tab-open-` key: the tab stays, so a close from elsewhere is still news.
  it("still tells a tab closed elsewhere after this page was refused opening it", async () => {
    const mod = await loadStoreWithBothTabs()
    mod.eventsSocket.onEvent({
      event: "status",
      key: "tab-open-b2",
      tone: "warning",
      message: "This tab's last run failed, so it will not be started by opening it.",
    })
    dropSecondTab(mod)
    mod.handleTabGone("s1", "b2")
    expect(await goneToasts()).toHaveLength(1)
  })

  // A stopped tab whose restart failed stays in the workspace, so its launch failure
  // is no reason to stay quiet when another device closes it later.
  it("still tells a kept tab closed elsewhere after its restart failed", async () => {
    const mod = await loadStoreWithBothTabs()
    launchFailed(mod)
    dropSecondTab(mod)
    mod.handleTabGone("s1", "b2")
    expect(await goneToasts()).toHaveLength(1)
  })

  it("forgets the oldest failed launches rather than keeping every one", async () => {
    const mod = await loadStoreWithBothTabs()
    for (let n = 0; n < 200; n += 1) launchFailed(mod, `gone-${n}`)
    mod.handleTabGone("s1", "gone-0")
    mod.handleTabGone("s1", "gone-199")
    expect(await goneToasts()).toHaveLength(1)
  })
})
