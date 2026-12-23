import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import "./store"

import type { Bootstrap } from "./bootstrapApi"
import { chip, proseText } from "./prose"
import { duxAnswer } from "@/test/duxAnswer"
import { FakeWebSocket } from "@/test/fakeWebSocket"

const { notices } = vi.hoisted(() => ({
  notices: [] as { tone: string; message: unknown; sticky: boolean }[],
}))

vi.mock("./notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./notify")>()
  return {
    ...actual,
    notify: (tone: string, message: unknown, opts?: { sticky?: boolean }) => {
      notices.push({ tone, message, sticky: opts?.sticky === true })
      return "id"
    },
    notifySuccess: (message: unknown, opts?: { sticky?: boolean }) => {
      notices.push({ tone: "success", message, sticky: opts?.sticky === true })
      return "id"
    },
    notifyWarning: (message: unknown, opts?: { sticky?: boolean }) => {
      notices.push({ tone: "warning", message, sticky: opts?.sticky === true })
      return "id"
    },
    notifyError: (message: unknown, opts?: { sticky?: boolean }) => {
      notices.push({ tone: "error", message, sticky: opts?.sticky === true })
      return "id"
    },
  }
})

function makeBootstrap(): Bootstrap {
  return {
    available_providers: ["claude"],
    macros: [],
    welcome_tips: [],
    dux_version: "v1.0.0",
    randomize_agent_names_by_default: false,
    gh_available: false,
    github_integration: false,
    copy_on_select: true,
    pr_banner_position: "top",
    agent_scrollback_lines: 10000,
    show_changes_pane: true,
    always_show_tab_strip: false,
    global_env: {},
    status_clear_seconds: 6,
  }
}

let deleteReply: () => Response = () => new Response(JSON.stringify({ branch: null }), { status: 200 })
let worktreesReply: () => Response | Promise<Response> = () =>
  new Response(JSON.stringify({ entries: [], leftovers: [], persons: [], unknown: [] }), {
    status: 200,
    headers: { "content-type": "application/json" },
  })
let worktreeListCalls = 0
let countCalls = 0

const fetchMock = vi.fn(async (input: unknown, init?: RequestInit) => {
  const url = String(input)
  if (url.includes("/api/v1/auth/status")) {
    return new Response(
      JSON.stringify({ password_set: false, required_here: false, signed_in: false }),
      { status: 200, headers: { "content-type": "application/json" } },
    )
  }
  if (url.includes("/api/v1/bootstrap")) {
    return new Response(JSON.stringify(makeBootstrap()), {
      status: 200,
      headers: { "content-type": "application/json" },
    })
  }
  if (url.includes("/api/v1/projects/worktree-counts")) {
    countCalls += 1
    return new Response(JSON.stringify({ counts: { p1: 1 } }), {
      status: 200,
      headers: { "content-type": "application/json" },
    })
  }
  if (url.includes("/api/v1/projects/p1/worktrees") && init?.method === "DELETE") {
    return deleteReply()
  }
  if (url.includes("/api/v1/projects/p1/worktrees")) {
    worktreeListCalls += 1
    return worktreesReply()
  }
  if (url.includes("/api/v1/projects/p1/leftover-folders/delete")) {
    return deleteReply()
  }
  return new Response(JSON.stringify({}), {
    status: 200,
    headers: { "content-type": "application/json" },
  })
})

beforeEach(() => {
  notices.length = 0
  worktreeListCalls = 0
  countCalls = 0
  worktreesReply = () =>
    new Response(JSON.stringify({ entries: [], leftovers: [], persons: [], unknown: [] }), {
      status: 200,
      headers: { "content-type": "application/json" },
    })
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
  fetchMock.mockClear()
})

async function loadStore() {
  const mod = await import("./store")
  await vi.waitFor(() => {
    expect(mod.getSnapshot().bootstrap).not.toBeNull()
  })
  mod.openAttachWorktree("p1")
  await vi.waitFor(() => expect(worktreeListCalls).toBe(1))
  worktreeListCalls = 0
  countCalls = 0
  notices.length = 0
  return mod
}

describe("reading a project's worktrees twice in a row", () => {
  const listing = (path: string) =>
    new Response(
      JSON.stringify({
        persons: [],
        unknown: [],
        entries: [
          {
            worktree_path: path,
            branch_name: "feat",
            branch: "feat",
            adoptable: true,
            reason: null,
            dirty: false,
            agent_id: null,
          },
        ],
        leftovers: [],
      }),
      { status: 200, headers: { "content-type": "application/json" } },
    )

  it("keeps the newer answer when the older one arrives after it", async () => {
    const held: ((r: Response) => void)[] = []
    worktreesReply = () => new Promise<Response>((resolve) => held.push(resolve))
    const mod = await import("./store")
    await vi.waitFor(() => expect(mod.getSnapshot().bootstrap).not.toBeNull())
    mod.openAttachWorktree("p1")
    mod.openAttachWorktree("p1")
    await vi.waitFor(() => expect(held).toHaveLength(2))
    held[1](listing("/wt/newer"))
    await vi.waitFor(() =>
      expect(mod.getSnapshot().attachWorktreeEntries.map((e) => e.worktree_path)).toEqual([
        "/wt/newer",
      ]),
    )
    held[0](listing("/wt/older"))
    await new Promise((r) => setTimeout(r, 20))
    expect(mod.getSnapshot().attachWorktreeEntries.map((e) => e.worktree_path)).toEqual([
      "/wt/newer",
    ])
  })

  it("keeps the newer answer when the older one fails after it", async () => {
    const held: ((r: Response) => void)[] = []
    worktreesReply = () => new Promise<Response>((resolve) => held.push(resolve))
    const mod = await import("./store")
    await vi.waitFor(() => expect(mod.getSnapshot().bootstrap).not.toBeNull())
    mod.openAttachWorktree("p1")
    mod.openAttachWorktree("p1")
    await vi.waitFor(() => expect(held).toHaveLength(2))
    held[1](listing("/wt/newer"))
    await vi.waitFor(() => expect(mod.getSnapshot().attachWorktreeLoading).toBe(false))
    held[0](new Response("{}", { status: 500, headers: { "x-dux-reason": "failed" } }))
    await new Promise((r) => setTimeout(r, 20))
    expect(mod.getSnapshot().attachWorktreeError).toBeNull()
    expect(mod.getSnapshot().attachWorktreeEntries).toHaveLength(1)
  })
})

describe("deleteProjectWorktree", () => {
  it("reports a clean delete as made and refreshes the worktrees and counts", async () => {
    deleteReply = () =>
      new Response(JSON.stringify({ branch: { name: "feat", outcome: "deleted" } }), {
        status: 200,
        headers: { "content-type": "application/json" },
      })
    const mod = await loadStore()
    const answer = await mod.deleteProjectWorktree("p1", "/wt/feat", true)
    expect(answer).toEqual({ kind: "went" })
    expect(notices).toHaveLength(1)
    expect(notices[0].tone).toBe("success")
    expect(notices[0].sticky).toBe(false)
    expect(proseText(notices[0].message as Parameters<typeof proseText>[0])).toContain("deleted its branch")
    await vi.waitFor(() => expect(worktreeListCalls).toBe(1))
    await vi.waitFor(() => expect(countCalls).toBe(1))
  })

  it("warns once in dux's words and refreshes when the worktree was removed but its branch was refused (422 x-dux-done: worktree)", async () => {
    const sentence = [
      "Removed the worktree at ",
      chip("/wt/feat"),
      ", but git refused to delete its branch ",
      chip("feat"),
      ": checked out elsewhere.",
    ]
    deleteReply = () =>
      duxAnswer(
        422,
        {
          "x-dux-reason": "refused",
          "x-dux-done": "worktree",
          "x-dux-field": "delete_branch",
        },
        sentence,
      )
    const mod = await loadStore()
    const answer = await mod.deleteProjectWorktree("p1", "/wt/feat", true)
    expect(answer).toEqual({ kind: "went" })
    expect(notices).toHaveLength(1)
    expect(notices[0].tone).toBe("warning")
    expect(notices[0].sticky).toBe(true)
    expect(notices[0].message).toEqual(sentence)
    await vi.waitFor(() => expect(worktreeListCalls).toBe(1))
    await vi.waitFor(() => expect(countCalls).toBe(1))
  })

  it("warns once in dux's words and refreshes when git unregistered the worktree but left the folder (500 x-dux-done: registration)", async () => {
    const sentence = [
      "Removed the worktree registration, but the folder at ",
      chip("/wt/feat"),
      " could not be deleted.",
    ]
    deleteReply = () =>
      duxAnswer(500, { "x-dux-reason": "failed", "x-dux-done": "registration" }, sentence)
    const mod = await loadStore()
    const answer = await mod.deleteProjectWorktree("p1", "/wt/feat", false)
    expect(answer).toEqual({ kind: "went" })
    expect(notices).toHaveLength(1)
    expect(notices[0].tone).toBe("warning")
    expect(notices[0].sticky).toBe(true)
    expect(notices[0].message).toEqual(sentence)
    await vi.waitFor(() => expect(worktreeListCalls).toBe(1))
    await vi.waitFor(() => expect(countCalls).toBe(1))
  })

  it.each([
    [
      "409 in-the-way",
      409,
      { "x-dux-reason": "in-the-way" },
      ["An agent is working in ", chip("/wt/feat"), ". Delete that agent first."],
    ],
    [
      "423 driven",
      423,
      { "x-dux-reason": "driven" },
      ["Firefox on Linux is driving ", chip("feat"), " right now."],
    ],
    [
      "422 refused",
      422,
      { "x-dux-reason": "refused" },
      [chip("/wt/feat"), " is not a worktree dux may remove."],
    ],
    [
      "404 unknown worktree",
      404,
      { "x-dux-reason": "unknown", "x-dux-subject": "worktree" },
      [chip("/wt/feat"), " is not a managed worktree of this project."],
    ],
    [
      "500 failed",
      500,
      { "x-dux-reason": "failed" },
      ["dux could not remove the worktree at ", chip("/wt/feat"), ": permission denied."],
    ],
  ] as const)(
    "returns a refusal carrying dux's chips without toasting and refreshes the list and counts on %s",
    async (_label, status, headers, sentence) => {
      deleteReply = () => duxAnswer(status, headers, [...sentence])
      const mod = await loadStore()
      const answer = await mod.deleteProjectWorktree("p1", "/wt/feat", true)
      expect(answer).toEqual({
        kind: "refused",
        message: [...sentence],
        notice: "error",
      })
      expect(notices).toEqual([])
      await vi.waitFor(() => expect(worktreeListCalls).toBe(1))
      await vi.waitFor(() => expect(countCalls).toBe(1))
    },
  )
})

describe("deleteLeftoverFolder", () => {
  it("reports a clean removal as made with chips and refreshes the worktrees and counts", async () => {
    const sentence = ["Deleted the left-over folder at ", chip("/wt/stuck"), "."]
    deleteReply = () =>
      new Response(
        JSON.stringify({
          removed: true,
          warning: false,
          message: proseText(sentence),
          segments: sentence,
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      )
    const mod = await loadStore()
    const answer = await mod.deleteLeftoverFolder("p1", "/wt/stuck", ["feat"])
    expect(answer).toEqual({ kind: "went" })
    expect(notices).toHaveLength(1)
    expect(notices[0].tone).toBe("success")
    expect(notices[0].message).toEqual(sentence)
    await vi.waitFor(() => expect(worktreeListCalls).toBe(1))
    await vi.waitFor(() => expect(countCalls).toBe(1))
  })

  it("reports a folder that was already gone with every branch dealt with when answered 200", async () => {
    const sentence = [
      "The left-over folder at ",
      chip("/wt/stuck"),
      " was already gone; deleted branch ",
      chip("feat"),
      ".",
    ]
    deleteReply = () =>
      new Response(
        JSON.stringify({
          removed: false,
          warning: false,
          message: proseText(sentence),
          segments: sentence,
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      )
    const mod = await loadStore()
    const answer = await mod.deleteLeftoverFolder("p1", "/wt/stuck", ["feat"])
    expect(answer).toEqual({ kind: "went" })
    expect(notices).toHaveLength(1)
    expect(notices[0].tone).toBe("success")
    expect(notices[0].message).toEqual(sentence)
    await vi.waitFor(() => expect(worktreeListCalls).toBe(1))
    await vi.waitFor(() => expect(countCalls).toBe(1))
  })

  it("warns once and refreshes when the folder was removed but a branch was refused (422 x-dux-done: folder)", async () => {
    const sentence = [
      "Deleted ",
      chip("/wt/stuck"),
      ", but kept branch ",
      chip("feat"),
      " because it moved.",
    ]
    deleteReply = () =>
      duxAnswer(
        422,
        {
          "x-dux-reason": "refused",
          "x-dux-done": "folder",
          "x-dux-field": "delete_branches",
        },
        sentence,
      )
    const mod = await loadStore()
    const answer = await mod.deleteLeftoverFolder("p1", "/wt/stuck", ["feat"])
    expect(answer).toEqual({ kind: "went" })
    expect(notices).toHaveLength(1)
    expect(notices[0].tone).toBe("warning")
    expect(notices[0].sticky).toBe(true)
    expect(notices[0].message).toEqual(sentence)
    await vi.waitFor(() => expect(worktreeListCalls).toBe(1))
    await vi.waitFor(() => expect(countCalls).toBe(1))
  })

  it("warns once, keeps the leftover row, and refreshes when files remain after dux tried to remove the folder (500 x-dux-done: folder-partly)", async () => {
    const stuck = {
      path: "/wt/stuck",
      branches: ["feat"],
      undeletable: [],
      branch_provenance: "created",
      left_by: "agent",
      offers_delete: true,
      in_use: null,
      folder_present: true,
    }
    const sentence = [
      "Tried to delete ",
      chip("/wt/stuck"),
      ", but ",
      chip("lock"),
      " and 2 more are still there.",
    ]
    let releaseRefresh: (r: Response) => void = () => {}
    let listCall = 0
    worktreesReply = () => {
      listCall += 1
      if (listCall === 1) {
        return new Response(JSON.stringify({ entries: [], leftovers: [stuck], persons: [], unknown: [] }), {
          status: 200,
          headers: { "content-type": "application/json" },
        })
      }
      return new Promise<Response>((resolve) => {
        releaseRefresh = resolve
      })
    }
    deleteReply = () =>
      duxAnswer(500, { "x-dux-reason": "failed", "x-dux-done": "folder-partly" }, sentence)
    const mod = await loadStore()
    await vi.waitFor(() =>
      expect(mod.getSnapshot().attachWorktreeLeftovers.map((f) => f.path)).toEqual(["/wt/stuck"]),
    )
    const answer = await mod.deleteLeftoverFolder("p1", "/wt/stuck", [])
    expect(answer).toEqual({ kind: "went" })
    expect(mod.getSnapshot().attachWorktreeLeftovers.map((f) => f.path)).toEqual(["/wt/stuck"])
    expect(notices).toHaveLength(1)
    expect(notices[0].tone).toBe("warning")
    expect(notices[0].sticky).toBe(true)
    expect(notices[0].message).toEqual(sentence)
    await vi.waitFor(() => expect(worktreeListCalls).toBe(1))
    await vi.waitFor(() => expect(countCalls).toBe(1))
    releaseRefresh(
      new Response(JSON.stringify({ entries: [], leftovers: [stuck], persons: [], unknown: [] }), {
        status: 200,
        headers: { "content-type": "application/json" },
      }),
    )
    await new Promise((r) => setTimeout(r, 20))
    expect(mod.getSnapshot().attachWorktreeLeftovers.map((f) => f.path)).toEqual(["/wt/stuck"])
  })

  it.each([
    [
      "404 unknown folder",
      404,
      { "x-dux-reason": "unknown", "x-dux-subject": "folder" },
      [chip("/wt/stuck"), " is not a left-over folder of this project."],
    ],
    [
      "422 refused",
      422,
      { "x-dux-reason": "refused" },
      [chip("/wt/stuck"), " is a symbolic link, so dux will not delete it."],
    ],
    [
      "409 in-the-way",
      409,
      { "x-dux-reason": "in-the-way" },
      ["Something is still using ", chip("/wt/stuck"), "."],
    ],
    [
      "500 failed",
      500,
      { "x-dux-reason": "failed" },
      ["dux could not delete ", chip("/wt/stuck"), ": permission denied."],
    ],
  ] as const)(
    "returns a refusal carrying dux's chips without toasting and refreshes the list and counts on %s",
    async (_label, status, headers, sentence) => {
      deleteReply = () => duxAnswer(status, headers, [...sentence])
      const mod = await loadStore()
      const answer = await mod.deleteLeftoverFolder("p1", "/wt/stuck", ["feat"])
      expect(answer).toEqual({
        kind: "refused",
        message: [...sentence],
        notice: "error",
      })
      expect(notices).toEqual([])
      await vi.waitFor(() => expect(worktreeListCalls).toBe(1))
      await vi.waitFor(() => expect(countCalls).toBe(1))
    },
  )
})
