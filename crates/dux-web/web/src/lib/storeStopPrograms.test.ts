import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import "./store"

import { FakeWebSocket } from "@/test/fakeWebSocket"

// The toasts the store raises, read through the mock rather than an import.
const toast = vi.hoisted(() =>
  Object.assign(vi.fn(), {
    success: vi.fn(),
    error: vi.fn(),
    info: vi.fn(),
    warning: vi.fn(),
    loading: vi.fn(),
    dismiss: vi.fn(),
    getToasts: vi.fn(() => []),
  }),
)
vi.mock("sonner", () => ({ toast }))

const sent: { url: string; method: string; body: unknown }[] = []
// The stop requests still to be refused as `409 attached`, naming these devices.
let refuseStopsNaming: unknown[] = []
// The stop requests still to be refused as `423 driven`, with this sentence.
let refuseStopsDriven: string | null = null
// Whether the stop and keep requests are refused as `409 changed` for a worktree,
// as dux answers an answer to a question settled since it was asked.
let refuseAsSettled = false
// What the server answers when asked whether the question still stands;
// `no-project` answers that dux does not know the project.
let standing: "stands" | "settled" | "unknown" | "no-project" = "stands"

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
    if (u.includes("stop-programs/standing")) {
      if (standing === "no-project") {
        return new Response(
          JSON.stringify({ error: "unknown", message: "dux has no such project." }),
          {
            status: 404,
            headers: {
              "content-type": "application/json",
              "x-dux-reason": "unknown",
              "x-dux-subject": "project",
            },
          },
        )
      }
      return new Response(JSON.stringify({ standing }), {
        status: 200,
        headers: { "content-type": "application/json" },
      })
    }
    if (refuseAsSettled && !u.includes("standing")) {
      return new Response(
        JSON.stringify({
          error: "changed",
          message: "Nothing was changed: the question about the worktree at /w/agent was settled.",
        }),
        {
          status: 409,
          headers: {
            "content-type": "application/json",
            "x-dux-reason": "changed",
            "x-dux-subject": "worktree",
          },
        },
      )
    }
    if (u.includes("stop-programs") && refuseStopsDriven !== null) {
      const message = refuseStopsDriven
      refuseStopsDriven = null
      return new Response(JSON.stringify({ error: "driven", message }), {
        status: 423,
        headers: { "content-type": "application/json", "x-dux-reason": "driven" },
      })
    }
    if (u.includes("stop-programs") && refuseStopsNaming.length > 0) {
      const blockers = refuseStopsNaming
      refuseStopsNaming = []
      return new Response(
        JSON.stringify({
          error: "attached",
          message: "Someone was using this until their connection dropped a moment ago.",
          blockers,
        }),
        { status: 409, headers: { "content-type": "application/json", "x-dux-reason": "attached" } },
      )
    }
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
  refuseStopsNaming = []
  refuseStopsDriven = null
  refuseAsSettled = false
  standing = "stands"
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
    asked: { run: "r1", turn: 5 },
    project_id: "p1",
    folder: "/w/agent",
    delete_branch: true,
    maker_unknown: false,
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

    void mod.stopProgramsAndDeleteWorktree(null)
    void mod.stopProgramsAndDeleteWorktree(null)
    await vi.waitFor(() => expect(sent).toHaveLength(1))
    expect(sent[0]).toEqual({
      url: "/api/v1/projects/p1/worktrees/stop-programs",
      method: "POST",
      body: {
        asked: { run: "r1", turn: 5 },
        folder: "/w/agent",
        delete_branch: true,
        maker_unknown: false,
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
    mod.eventsSocket.onEvent({ event: "status_cleared", key: "stop-programs-settled:r1:6:/w/other" })
    expect(mod.getSnapshot().stopProgramsAsk).not.toBeNull()
    mod.eventsSocket.onEvent({ event: "status_cleared", key: "stop-programs-settled:r1:6:/w/agent" })
    expect(mod.getSnapshot().stopProgramsAsk).toBeNull()

    mod.askStopPrograms({ target: { ...ask.target, asked: { run: "r1", turn: 7 } }, question })
    void mod.stopProgramsAndDeleteWorktree(null)
    mod.eventsSocket.onEvent({ event: "status_cleared", key: "stop-programs-settled:r1:8:/w/agent" })
    expect(mod.getSnapshot().stopProgramsAsk).not.toBeNull()
  })

  it("stays open over a settle from before it was asked, whichever arrives first", async () => {
    const mod = await loadStore()
    // The worktree manager settles the question when it admits the removal,
    // then asks the new one; the settle's frame may land after the question.
    mod.askStopPrograms({ target: ask.target, question })
    mod.eventsSocket.onEvent({ event: "status_cleared", key: "stop-programs-settled:r1:4:/w/agent" })
    mod.eventsSocket.onEvent({
      event: "status_cleared",
      key: "stop-programs-settled-project:r1:4:p1",
    })
    expect(mod.getSnapshot().stopProgramsAsk).not.toBeNull()
    mod.closeStopPrograms()

    // A settle heard before the question it settles keeps that question shut.
    mod.eventsSocket.onEvent({ event: "status_cleared", key: "stop-programs-settled:r1:9:/w/agent" })
    mod.askStopPrograms({ target: { ...ask.target, asked: { run: "r1", turn: 8 } }, question })
    expect(mod.getSnapshot().stopProgramsAsk).toBeNull()
    mod.askStopPrograms({ target: { ...ask.target, asked: { run: "r1", turn: 10 } }, question })
    expect(mod.getSnapshot().stopProgramsAsk).not.toBeNull()
  })

  it("a stop refused for an attached device names it and goes ahead over exactly it", async () => {
    const mod = await loadStore()
    const lost = {
      surface: "browser",
      device: "Firefox",
      address: null,
      verified: false,
      driving: false,
      target: { kind: "terminal", id: "t1" },
      key: "lost-1",
    }
    refuseStopsNaming = [lost]
    mod.askStopPrograms({ target: ask.target, question })
    const refused = await mod.stopProgramsAndDeleteWorktree(null)
    expect(refused).toMatchObject({ kind: "attached", blockers: [{ key: "lost-1" }] })
    expect(mod.getSnapshot().stopProgramsAsk).not.toBeNull()
    expect(mod.getSnapshot().stopProgramsBusy).toBe(false)
    expect(sent[0]?.url).toBe("/api/v1/projects/p1/worktrees/stop-programs")

    const ahead = await mod.stopProgramsAndDeleteWorktree(["lost-1"])
    expect(ahead).toEqual({ kind: "went" })
    expect(sent[1]?.url).toBe(
      "/api/v1/projects/p1/worktrees/stop-programs?force_connected=lost-1",
    )
    expect(mod.getSnapshot().stopProgramsBusy).toBe(true)
  })

  // The removal dux asked about was of a worktree it cannot tell it made; the
  // answer says so again, or dux refuses it as one of its own.
  it("a stop of a worktree whose maker dux cannot tell sends that back", async () => {
    const mod = await loadStore()
    mod.eventsSocket.onEvent({
      event: "status",
      key: "op-delete",
      tone: "warning",
      message: "The worktree at /w/agent is still in use.",
      ask: { ...ask, target: { ...ask.target, delete_branch: false, maker_unknown: true } },
    })
    await mod.stopProgramsAndDeleteWorktree(null)
    expect(sent[0]?.body).toMatchObject({ delete_branch: false, maker_unknown: true })
  })

  it("Keep names the question it answers", async () => {
    const mod = await loadStore()
    mod.askStopPrograms({ target: ask.target, question })
    mod.keepStopProgramsWorktree()
    await vi.waitFor(() => expect(sent).toHaveLength(1))
    expect(sent[0]).toEqual({
      url: "/api/v1/projects/p1/worktrees/keep",
      method: "POST",
      body: { asked: { run: "r1", turn: 5 }, folder: "/w/agent" },
    })
    expect(mod.getSnapshot().stopProgramsAsk).toBeNull()
  })

  it("a stop refused because its question was settled closes the dialog and says why", async () => {
    const mod = await loadStore()
    refuseAsSettled = true
    mod.askStopPrograms({ target: ask.target, question })
    const answer = await mod.stopProgramsAndDeleteWorktree(null)
    expect(answer).toMatchObject({ kind: "gone" })
    expect(answer.kind === "gone" ? answer.message : null).toContain("was settled")
    expect(mod.getSnapshot().stopProgramsAsk).toBeNull()
    expect(mod.getSnapshot().stopProgramsBusy).toBe(false)
  })

  it("a keep refused because its question was settled says why as a status", async () => {
    const mod = await loadStore()
    refuseAsSettled = true
    mod.askStopPrograms({ target: ask.target, question })
    mod.keepStopProgramsWorktree()
    await vi.waitFor(() => expect(toast.warning).toHaveBeenCalled())
    expect(JSON.stringify(toast.warning.mock.calls[0])).toContain("was settled")
    expect(toast.error).not.toHaveBeenCalled()
    expect(mod.getSnapshot().stopProgramsAsk).toBeNull()
  })

  it("a refusal that is not about attached devices keeps the question open and says why", async () => {
    const mod = await loadStore()
    refuseStopsDriven = "Firefox on Linux is driving the terminal. dux did not make the change."
    mod.askStopPrograms({ target: ask.target, question })
    const refused = await mod.stopProgramsAndDeleteWorktree(null)
    expect(refused).toMatchObject({ kind: "refused" })
    expect(mod.getSnapshot().stopProgramsAsk).not.toBeNull()
    expect(mod.getSnapshot().stopProgramsBusy).toBe(false)
  })

  it("closes when its project is gone from dux", async () => {
    const mod = await loadStore()
    mod.askStopPrograms({ target: ask.target, question })
    mod.eventsSocket.onEvent({
      event: "status_cleared",
      key: "stop-programs-settled-project:r1:6:p2",
    })
    expect(mod.getSnapshot().stopProgramsAsk).not.toBeNull()
    mod.eventsSocket.onEvent({
      event: "status_cleared",
      key: "stop-programs-settled-project:r1:6:p1",
    })
    expect(mod.getSnapshot().stopProgramsAsk).toBeNull()
  })

  async function reopen(mod: Awaited<ReturnType<typeof loadStore>>): Promise<string> {
    fetchMock.mockClear()
    mod.eventsSocket.onOpen?.()
    await vi.waitFor(() =>
      expect(fetchMock.mock.calls.some(([u]) => String(u).includes("stop-programs/standing"))).toBe(
        true,
      ),
    )
    return String(
      fetchMock.mock.calls.find(([u]) => String(u).includes("stop-programs/standing"))?.[0],
    )
  }

  it("a page back from a lost connection asks about its own question by its identity", async () => {
    const mod = await loadStore()
    // The first open after boot is the page's own and recovers nothing.
    mod.eventsSocket.onOpen?.()
    mod.askStopPrograms({ target: ask.target, question })
    // A page restored from the back/forward cache reopens without ever
    // reconnecting; it asks all the same.
    const asked = await reopen(mod)
    const query = new URL(asked, "http://localhost").searchParams
    expect(asked).toContain("/api/v1/projects/p1/worktrees/stop-programs/standing?")
    expect(query.get("folder")).toBe("/w/agent")
    expect(query.get("run")).toBe("r1")
    expect(query.get("turn")).toBe("5")
    expect(query.has("since_ms")).toBe(false)
    await Promise.resolve()
    expect(mod.getSnapshot().stopProgramsAsk).not.toBeNull()
  })

  it("closes on reconnect when its question was settled meanwhile", async () => {
    const mod = await loadStore()
    mod.eventsSocket.onOpen?.()
    mod.askStopPrograms({ target: ask.target, question })
    standing = "settled"
    await reopen(mod)
    await vi.waitFor(() => expect(mod.getSnapshot().stopProgramsAsk).toBeNull())
  })

  it("closes on reconnect and says so when dux cannot tell whether it stands", async () => {
    const mod = await loadStore()
    mod.eventsSocket.onOpen?.()
    mod.askStopPrograms({ target: ask.target, question })
    standing = "unknown"
    await reopen(mod)
    await vi.waitFor(() => expect(mod.getSnapshot().stopProgramsAsk).toBeNull())
    expect(toast.info).toHaveBeenCalled()
  })

  it("closes on reconnect when its project is gone from dux", async () => {
    const mod = await loadStore()
    mod.eventsSocket.onOpen?.()
    mod.askStopPrograms({ target: ask.target, question })
    standing = "no-project"
    await reopen(mod)
    await vi.waitFor(() => expect(mod.getSnapshot().stopProgramsAsk).toBeNull())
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
