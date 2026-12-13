import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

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

const sent: { url: string; method: string; body: unknown }[] = []

const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
  const u = String(url)
  if (u.includes("/api/v1/auth/status")) {
    return new Response(
      JSON.stringify({ password_set: false, required_here: false, signed_in: false }),
      { status: 200, headers: { "content-type": "application/json" } },
    )
  }
  if (u.includes("/worktrees/stop-programs") || u.includes("/worktrees/keep")) {
    sent.push({
      url: u,
      method: init?.method ?? "GET",
      body: init?.body ? JSON.parse(String(init.body)) : null,
    })
    const reply = u.includes("stop-programs") ? { key: "op-stop" } : {}
    return new Response(JSON.stringify(reply), {
      status: 200,
      headers: { "content-type": "application/json" },
    })
  }
  return new Response("{}", { status: 200, headers: { "content-type": "application/json" } })
})

beforeEach(() => {
  vi.clearAllMocks()
  sent.length = 0
  vi.stubGlobal("location", { host: "localhost:0" })
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {}, removeItem: () => {} })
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

async function loadStore() {
  const mod = await import("./store")
  await vi.waitFor(() => {
    expect(mod.getSnapshot().booted).toBe(true)
  })
  return mod
}

const question = ["The worktree at ", { name: "/w/agent", quoted: false }, " is still in use."]
const ask = {
  kind: "stop_programs",
  target: {
    project_id: "p1",
    folder: "/w/agent",
    delete_branch: true,
    programs: [
      {
        pid: 12,
        start_time: "9007199254740993",
        command: "npm exec",
        session: 10,
        session_start: "9007199254740991",
      },
    ],
  },
  question,
}

describe("the question about programs in a kept worktree", () => {
  it("opens from the delete's final and stays busy until the stop's own final lands", async () => {
    const mod = await loadStore()
    mod.eventsSocket.onEvent({
      event: "status",
      key: "op-delete",
      tone: "warning",
      message: "Deleted agent \"a\". The worktree at /w/agent is still in use.",
      ask,
    })
    expect(mod.getSnapshot().stopProgramsAsk?.target.folder).toBe("/w/agent")

    mod.stopProgramsAndDeleteWorktree()
    mod.stopProgramsAndDeleteWorktree()
    await vi.waitFor(() => expect(sent).toHaveLength(1))
    expect(sent[0]).toEqual({
      url: "/api/v1/projects/p1/worktrees/stop-programs",
      method: "POST",
      body: {
        folder: "/w/agent",
        delete_branch: true,
        // The start times go back exactly as dux sent them.
        programs: [
          {
            pid: 12,
            start_time: "9007199254740993",
            command: "npm exec",
            session: 10,
            session_start: "9007199254740991",
          },
        ],
      },
    })
    expect(mod.getSnapshot().stopProgramsBusy).toBe(true)

    mod.eventsSocket.onEvent({ event: "status", key: "op-stop", tone: "busy", message: "Stopping…" })
    mod.eventsSocket.onEvent({ event: "status", key: "other", tone: "info", message: "Pushed." })
    expect(mod.getSnapshot().stopProgramsAsk).not.toBeNull()
    mod.eventsSocket.onEvent({ event: "status", key: "op-stop", tone: "info", message: "Stopped." })
    // The final may land before the reply naming its key; either order closes it.
    await vi.waitFor(() => expect(mod.getSnapshot().stopProgramsAsk).toBeNull())
    expect(mod.getSnapshot().stopProgramsBusy).toBe(false)
  })

  it("closes when another surface settles it, unless this page waits for its own stop", async () => {
    const mod = await loadStore()
    mod.askStopPrograms({ target: ask.target, question })
    mod.eventsSocket.onEvent({ event: "status_cleared", key: "stop-programs-settled:/w/other" })
    expect(mod.getSnapshot().stopProgramsAsk).not.toBeNull()
    mod.eventsSocket.onEvent({ event: "status_cleared", key: "stop-programs-settled:/w/agent" })
    expect(mod.getSnapshot().stopProgramsAsk).toBeNull()

    mod.askStopPrograms({ target: ask.target, question })
    mod.stopProgramsAndDeleteWorktree()
    mod.eventsSocket.onEvent({ event: "status_cleared", key: "stop-programs-settled:/w/agent" })
    expect(mod.getSnapshot().stopProgramsAsk).not.toBeNull()
  })

  it("keeping closes it and asks dux to say the worktree was kept", async () => {
    const mod = await loadStore()
    mod.askStopPrograms({ target: ask.target, question })
    mod.keepStopProgramsWorktree()
    expect(mod.getSnapshot().stopProgramsAsk).toBeNull()
    await vi.waitFor(() => expect(sent).toHaveLength(1))
    expect(sent[0]).toMatchObject({
      url: "/api/v1/projects/p1/worktrees/keep",
      body: { folder: "/w/agent" },
    })
  })
})
