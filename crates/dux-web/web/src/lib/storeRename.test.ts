import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

// Loaded once at collection, where no test timeout applies and, with no window
// stubbed yet, the store boots nothing. Its first load is by far the slowest
// step in the file; left to the first test, a busy machine pushes that test
// past its timeout. Every test still imports its own fresh instance after
// `vi.resetModules`.
import "./store"

import { toastText } from "@/test/toastText"
import { FakeWebSocket } from "@/test/fakeWebSocket"

// The rename dialog's save, driven through the store: a second press while the
// first request is still out must send nothing, rather than racing it to the
// server and toasting the loser's refusal.

const spineBody = {
  projects: [{ id: "p1", name: "widget" }],
  sessions: [
    {
      id: "s1",
      title: null,
      workspace: {
        kind: "managed",
        project_id: "p1",
        branch_name: "feat/login",
        initial_branch: "feat/login",
        branch_provenance: "created",
        source_branch: "main",
        worktree_path: "/tmp/feat-login",
      },
    },
  ],
  sidebar: { groups: [], agentless_start: null },
}

const patches: string[] = []
let answerPatch: (() => void) | null = null
// What dux answers the rename with, once the test lets the request finish.
let patchAnswer: () => Response = () => reply({})

function reply(body: unknown): Response {
  return {
    ok: true,
    status: 200,
    json: async () => body,
    text: async () => JSON.stringify(body),
    headers: { get: () => "application/json" },
  } as unknown as Response
}

const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
  if (String(url).includes("/api/v1/auth/status")) {
    return new Response(
      JSON.stringify({ password_set: false, required_here: false, signed_in: false }),
      { status: 200, headers: { "content-type": "application/json" } },
    )
  }
  const u = String(url)
  if (init?.method === "PATCH") {
    patches.push(u)
    await new Promise<void>((done) => {
      answerPatch = done
    })
    return patchAnswer()
  }
  if (u.includes("/api/v1/workspace")) return reply(spineBody)
  return reply({})
})

const toasts: { tone: string; message: string }[] = []
vi.mock("sonner", () => {
  const record = (tone: string) => (message: unknown) => {
    toasts.push({ tone, message: toastText(message) })
    return tone
  }
  return {
    toast: Object.assign(record("info"), {
      info: record("info"),
      error: record("error"),
      success: record("success"),
      warning: record("warning"),
      loading: record("loading"),
      dismiss: () => {},
      custom: () => {},
    }),
  }
})

beforeEach(() => {
  patches.length = 0
  answerPatch = null
  patchAnswer = () => reply({})
  toasts.length = 0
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

async function loadStore() {
  const mod = await import("./store")
  await vi.waitFor(() => {
    expect(mod.getSnapshot().spine).not.toBeNull()
  })
  return mod
}

describe("saving a rename", () => {
  it("sends one request however often Save is pressed while it is out", async () => {
    const mod = await loadStore()
    mod.openRename("s1")
    mod.setRenameDraft("feat/signin")

    const first = mod.submitRename()
    const second = mod.submitRename()
    await vi.waitFor(() => expect(answerPatch).not.toBeNull())
    expect(mod.getSnapshot().renamePending).toBe(true)
    await second
    expect(patches).toHaveLength(1)

    answerPatch!()
    await first
    expect(patches).toHaveLength(1)
    expect(mod.getSnapshot().renamePending).toBe(false)
    expect(mod.getSnapshot().renameTarget).toBeNull()
    expect(toasts.filter((t) => t.tone === "error")).toEqual([])
  })

  it("closes when dux took the branch rename under its record", async () => {
    const mod = await loadStore()
    mod.openRename("s1")
    mod.setRenameDraft("feat/signin")
    patchAnswer = () =>
      new Response(
        JSON.stringify({ id: "op-1", state: "running", kind: "agent.rename" }),
        {
          status: 202,
          headers: { "content-type": "application/json", "x-dux-operation": "op-1" },
        },
      )

    const saving = mod.submitRename()
    await vi.waitFor(() => expect(answerPatch).not.toBeNull())
    answerPatch!()
    await saving

    expect(mod.getSnapshot().renameTarget).toBeNull()
    expect(toasts.filter((t) => t.tone === "error")).toEqual([])
  })

  it("keeps the dialog and what was typed, and tells once, when its record had already failed", async () => {
    const mod = await loadStore()
    mod.openRename("s1")
    mod.setRenameDraft("feat/signin")
    patchAnswer = () =>
      new Response(
        JSON.stringify({
          id: "op-1",
          state: "failed",
          kind: "agent.rename",
          message: "The branch took a commit while it was being renamed.",
        }),
        {
          status: 202,
          headers: { "content-type": "application/json", "x-dux-operation": "op-1" },
        },
      )

    const saving = mod.submitRename()
    await vi.waitFor(() => expect(answerPatch).not.toBeNull())
    answerPatch!()
    await saving

    expect(mod.getSnapshot().renameTarget).toBe("s1")
    expect(mod.getSnapshot().renameDraft).toBe("feat/signin")
    expect(toasts.filter((t) => t.tone === "error")).toEqual([
      { tone: "error", message: "The branch took a commit while it was being renamed." },
    ])

    mod.eventsSocket.onEvent({
      event: "status",
      key: "op-1",
      tone: "error",
      message: "The branch took a commit while it was being renamed.",
    })
    expect(toasts.filter((t) => t.tone === "error")).toHaveLength(1)
  })

  it("tells dux's sentence once for a branch rename it took without a record", async () => {
    const mod = await loadStore()
    mod.openRename("s1")
    mod.setRenameDraft("feat/signin")
    patchAnswer = () =>
      new Response(
        JSON.stringify({ message: "dux took the rename, but keeps no record of it." }),
        {
          status: 202,
          headers: {
            "content-type": "application/json",
            "x-dux-accepted": "without-record",
          },
        },
      )

    const saving = mod.submitRename()
    await vi.waitFor(() => expect(answerPatch).not.toBeNull())
    answerPatch!()
    await saving

    expect(mod.getSnapshot().renameTarget).toBeNull()
    expect(toasts.filter((t) => t.tone === "info")).toEqual([
      { tone: "info", message: "dux took the rename, but keeps no record of it." },
    ])
    expect(toasts.filter((t) => t.tone === "error")).toEqual([])
  })
})
