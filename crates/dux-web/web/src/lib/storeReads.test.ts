import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import "./store"

import { BootstrapFetchError, type Bootstrap, fetchBootstrap } from "./bootstrapApi"
import { ReleaseNotesFetchError, firstLoadApi } from "./firstLoadApi"
import { ReplyError } from "./jsonRequest"
import { chip, proseText } from "./prose"
import { ResourcesFetchError, resourcesApi } from "./resourcesApi"
import { WorkspaceFetchError, fetchWorkspace } from "./workspaceApi"
import { duxAnswer } from "@/test/duxAnswer"
import { FakeWebSocket } from "@/test/fakeWebSocket"

const { notices, dismissed } = vi.hoisted(() => ({
  notices: [] as { tone: string; message: unknown }[],
  dismissed: [] as unknown[],
}))

vi.mock("./notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./notify")>()
  return {
    ...actual,
    notify: (tone: string, message: unknown) => {
      notices.push({ tone, message })
      return "id"
    },
    notifyError: (message: unknown) => {
      notices.push({ tone: "error", message })
      return "id"
    },
    notifyWarning: (message: unknown) => {
      notices.push({ tone: "warning", message })
      return "id"
    },
    notifyInfo: (message: unknown) => {
      notices.push({ tone: "info", message })
      return "id"
    },
    notifySuccess: (message: unknown) => {
      notices.push({ tone: "success", message })
      return "id"
    },
    notifyStatus: (tone: string, message: unknown) => {
      notices.push({ tone, message })
      return "id"
    },
    dismissNotification: (id?: unknown) => {
      dismissed.push(id)
    },
  }
})

function makeBootstrap(): Bootstrap {
  return {
    available_providers: ["claude"],
    macros: [],
    welcome_tips: [],
    dux_version: "v1.2.3",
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

const SPINE = {
  rev: 1,
  projects: [{ id: "p1", name: "alpha", path: "/repo/alpha", path_missing: false, leading_branch: "main", current_branch: "main", branch_status: "leading", default_provider: "claude" }],
  sessions: [
    {
      id: "s1",
      title: "worker",
      provider: "claude",
      status: "active",
      auto_reopen_enabled: false,
      tabs: [{ id: "s1", provider: "claude", order: 0, working: false, has_output: false, has_live_process: true }],
      slot_tab_id: "s1",
      has_output: false,
      working: false,
      workspace: {
        kind: "managed",
        project_id: "p1",
        branch_name: "worker",
        initial_branch: "worker",
        branch_provenance: "created",
        source_branch: "main",
        worktree_path: "/wt/worker",
      },
      created_at: "2026-01-01T00:00:00Z",
      updated_at: "2026-01-01T00:00:00Z",
    },
  ],
  terminals: [],
  sidebar: { groups: [], agentless_start: null },
}

let handler: (url: string, init?: RequestInit) => Response | Promise<Response> | null = () => null

const fetchMock = vi.fn(async (input: unknown, init?: RequestInit) => {
  const url = String(input)
  const custom = handler(url, init)
  if (custom !== null) return custom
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
  if (url.includes("/api/v1/workspace")) {
    return new Response(JSON.stringify(SPINE), {
      status: 200,
      headers: { "content-type": "application/json" },
    })
  }
  return new Response(JSON.stringify({}), {
    status: 200,
    headers: { "content-type": "application/json" },
  })
})

beforeEach(() => {
  notices.length = 0
  dismissed.length = 0
  handler = () => null
  vi.stubGlobal("location", { host: "localhost:0", pathname: "/", search: "", hash: "" })
  vi.stubGlobal("localStorage", {
    getItem: () => null,
    setItem: () => {},
    removeItem: () => {},
  })
  vi.stubGlobal("window", { addEventListener: () => {} })
  vi.stubGlobal("history", { go: () => {}, pushState: () => {}, replaceState: () => {}, state: null })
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
    expect(mod.getSnapshot().spine).not.toBeNull()
  })
  notices.length = 0
  return mod
}

describe("read error classes carry ReplyError reason, subject and chips", () => {
  it("WorkspaceFetchError, BootstrapFetchError, ResourcesFetchError, and ReleaseNotesFetchError extend ReplyError", async () => {
    handler = (url) => {
      if (url.includes("/api/v1/workspace")) {
        return duxAnswer(503, { "x-dux-reason": "not-sent" }, ["dux's engine is not running."])
      }
      if (url.includes("/api/v1/bootstrap")) {
        return duxAnswer(503, { "x-dux-reason": "no-answer" }, ["dux's engine did not answer."])
      }
      if (url.includes("/api/v1/resources")) {
        return duxAnswer(503, { "x-dux-reason": "not-sent" }, ["dux's engine is not running."])
      }
      if (url.includes("/api/v1/release-notes")) {
        return duxAnswer(
          404,
          { "x-dux-reason": "unknown", "x-dux-subject": "release-notes" },
          ["GitHub has no published release for tag ", chip("v1.2.3"), "."],
        )
      }
      return null
    }

    const wsErr = await fetchWorkspace().catch((e) => e)
    expect(wsErr).toBeInstanceOf(WorkspaceFetchError)
    expect(wsErr).toBeInstanceOf(ReplyError)
    expect(wsErr).toMatchObject({ kind: "no-answer", reason: "not-sent" })

    const bsErr = await fetchBootstrap().catch((e) => e)
    expect(bsErr).toBeInstanceOf(BootstrapFetchError)
    expect(bsErr).toBeInstanceOf(ReplyError)
    expect(bsErr).toMatchObject({ kind: "no-answer", reason: "no-answer" })

    const resErr = await resourcesApi.get().catch((e) => e)
    expect(resErr).toBeInstanceOf(ResourcesFetchError)
    expect(resErr).toBeInstanceOf(ReplyError)
    expect(resErr).toMatchObject({ kind: "no-answer", reason: "not-sent" })

    const rnErr = await firstLoadApi.fetchReleaseNotes().catch((e) => e)
    expect(rnErr).toBeInstanceOf(ReleaseNotesFetchError)
    expect(rnErr).toBeInstanceOf(ReplyError)
    expect(rnErr).toMatchObject({
      kind: "wrong",
      reason: "unknown",
      subject: "release-notes",
      said: ["GitHub has no published release for tag ", chip("v1.2.3"), "."],
    })
  })
})

describe("workspace read failures", () => {
  it("records workspaceError on initial 503 not-sent/no-answer and clears it once the workspace arrives", async () => {
    const engineDown = ["dux's engine is not running."]
    let workspaceMode: "not-sent" | "no-answer" | "ok" = "not-sent"
    handler = (url) => {
      if (!url.includes("/api/v1/workspace")) return null
      if (workspaceMode === "not-sent") {
        return duxAnswer(503, { "x-dux-reason": "not-sent" }, engineDown)
      }
      if (workspaceMode === "no-answer") {
        return duxAnswer(503, { "x-dux-reason": "no-answer" }, ["dux's engine did not answer."])
      }
      return new Response(JSON.stringify(SPINE), {
        status: 200,
        headers: { "content-type": "application/json" },
      })
    }

    const mod = await import("./store")
    await vi.waitFor(() => expect(mod.getSnapshot().workspaceError).toEqual(engineDown))
    expect(mod.getSnapshot().spine).toBeNull()

    mod.openNewLauncher()
    mod.openAgentTerminalPicker()
    mod.openNewAgentPicker("new")
    mod.openNewAgentPicker("from_worktree")
    mod.openCreateAgent("p1")
    mod.openForkAgent("s1")
    mod.openCreateAgentFromPr(null)
    mod.openStandaloneAgentPicker()
    mod.openAddProject()
    mod.openAddProjectForInit()
    mod.openCloneProject()
    expect(mod.getSnapshot().newLauncherOpen).toBe(false)
    expect(mod.getSnapshot().newAgentPickerOpen).toBe(false)
    expect(mod.getSnapshot().createAgentTarget).toBeNull()
    expect(mod.getSnapshot().standaloneAgentPickerOpen).toBe(false)
    expect(mod.getSnapshot().addProjectOpen).toBe(false)
    expect(mod.getSnapshot().cloneProject).toBeNull()

    workspaceMode = "ok"
    mod.eventsSocket.onEvent({ event: "workspace", workspace: SPINE } as never)
    await vi.waitFor(() => expect(mod.getSnapshot().spine).not.toBeNull())
    expect(mod.getSnapshot().workspaceError).toBeNull()

    mod.openNewLauncher()
    expect(mod.getSnapshot().newLauncherOpen).toBe(true)
    mod.closeNewLauncher()
    mod.openNewAgentPicker("new")
    expect(mod.getSnapshot().newAgentPickerOpen).toBe(true)
    mod.closeNewAgentPicker()
    mod.openCreateAgentFromPr(null)
    expect(mod.getSnapshot().createAgentTarget).toEqual({ kind: "pr", projectId: null })
    mod.closeCreateAgent()
    mod.openStandaloneAgentPicker()
    expect(mod.getSnapshot().standaloneAgentPickerOpen).toBe(true)
    mod.closeStandaloneAgentPicker()
    mod.openAddProject()
    expect(mod.getSnapshot().addProjectOpen).toBe(true)
    mod.closeAddProject()
    mod.openCloneProject()
    expect(mod.getSnapshot().cloneProject).not.toBeNull()
    mod.closeCloneProject()
  })

  it("keeps a workspace already on screen when a later workspace fetch answers 503 no-answer", async () => {
    let failWorkspace = false
    handler = (url) => {
      if (url.includes("/api/v1/workspace") && failWorkspace) {
        return duxAnswer(503, { "x-dux-reason": "no-answer" }, ["dux's engine did not answer."])
      }
      return null
    }
    const mod = await loadStore()
    expect(mod.getSnapshot().spine?.sessions).toHaveLength(1)
    expect(mod.getSnapshot().workspaceError).toBeNull()

    failWorkspace = true
    mod.eventsSocket.onEvent({ event: "sessions.changed" } as never)
    await vi.waitFor(() =>
      expect(
        fetchMock.mock.calls.filter(([u]) => String(u).includes("/api/v1/workspace")).length,
      ).toBeGreaterThanOrEqual(2),
    )
    await new Promise((r) => setTimeout(r, 20))
    expect(mod.getSnapshot().spine?.sessions).toHaveLength(1)
    expect(mod.getSnapshot().workspaceError).toBeNull()
  })
})

describe("project reads preserve chips and never look empty on 503 or 500", () => {
  it("openAttachWorktree sets attachWorktreeError with chips on 500 failed without toasting", async () => {
    const failed = ["dux could not list worktrees for ", chip("alpha"), ": git failed."]
    handler = (url) =>
      url.includes("/api/v1/projects/p1/worktrees")
        ? duxAnswer(500, { "x-dux-reason": "failed" }, failed)
        : null
    const mod = await loadStore()
    mod.openAttachWorktree("p1")
    await vi.waitFor(() => expect(mod.getSnapshot().attachWorktreeLoading).toBe(false))
    expect(mod.getSnapshot().attachWorktreeError).toEqual(failed)
    expect(notices).toEqual([])
  })

  it("drops the deleted worktree or leftover row and shows the refresh failure when a refresh after a made delete answers 503 not-sent", async () => {
    let calls = 0
    const unavailable = ["dux's engine could not be reached. Try again."]
    handler = (url) => {
      if (!url.includes("/api/v1/projects/p1/worktrees")) return null
      calls += 1
      if (calls === 1) {
        return new Response(
          JSON.stringify({
            persons: [],
            unknown: [],
            entries: [
              {
                branch_name: "feat",
                worktree_path: "/wt/feat",
                branch: "feat",
                adoptable: true,
                reason: null,
                dirty: false,
                agent_id: null,
                being_removed: false,
                in_use: null,
              },
              {
                branch_name: "other",
                worktree_path: "/wt/other",
                branch: "other",
                adoptable: true,
                reason: null,
                dirty: false,
                agent_id: null,
                being_removed: false,
                in_use: null,
              },
            ],
            leftovers: [
              {
                path: "/wt/stuck",
                branches: ["stuck"],
                undeletable: [],
                branch_provenance: "created",
                left_by: "agent",
                offers_delete: true,
                in_use: null,
                folder_present: true,
              },
              {
                path: "/wt/keep-stuck",
                branches: [],
                undeletable: [],
                branch_provenance: null,
                left_by: "agent",
                offers_delete: true,
                in_use: null,
                folder_present: true,
              },
            ],
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        )
      }
      return duxAnswer(503, { "x-dux-reason": "not-sent" }, unavailable)
    }
    const mod = await loadStore()
    mod.openAttachWorktree("p1")
    await vi.waitFor(() => expect(mod.getSnapshot().attachWorktreeEntries).toHaveLength(2))
    expect(mod.getSnapshot().attachWorktreeLeftovers).toHaveLength(2)

    handler = (url, init) => {
      if (url.includes("/api/v1/projects/p1/worktrees") && init?.method === "DELETE") {
        return new Response(JSON.stringify({ branch: null }), {
          status: 200,
          headers: { "content-type": "application/json" },
        })
      }
      if (url.includes("/api/v1/projects/p1/leftover-folders/delete") && init?.method === "POST") {
        return new Response(
          JSON.stringify({
            removed: true,
            warning: false,
            message: "Deleted the left-over folder.",
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        )
      }
      if (url.includes("/api/v1/projects/p1/worktrees")) {
        return duxAnswer(503, { "x-dux-reason": "not-sent" }, unavailable)
      }
      return null
    }

    await mod.deleteProjectWorktree("p1", "/wt/feat", false)
    await vi.waitFor(() => expect(mod.getSnapshot().attachWorktreeError).toEqual(unavailable))
    expect(mod.getSnapshot().attachWorktreeEntries.map((e) => e.worktree_path)).toEqual(["/wt/other"])

    await mod.deleteLeftoverFolder("p1", "/wt/stuck", ["stuck"])
    await vi.waitFor(() => expect(mod.getSnapshot().attachWorktreeError).toEqual(unavailable))
    expect(mod.getSnapshot().attachWorktreeLeftovers.map((f) => f.path)).toEqual(["/wt/keep-stuck"])
  })

  it("drops a worktree row on a partly-done delete whose done list names worktree even when refresh fails, and keeps rows without it", async () => {
    const unavailable = ["dux's engine could not be reached. Try again."]
    const branchRefused = [
      "Removed the worktree at ",
      chip("/wt/feat"),
      ", but git refused to delete its branch ",
      chip("feat"),
      ".",
    ]
    const registrationOnly = [
      "Removed the worktree registration, but the folder at ",
      chip("/wt/other"),
      " could not be deleted.",
    ]
    const partialFolder = [
      "Tried to delete ",
      chip("/wt/stuck"),
      ", but ",
      chip("lock"),
      " is still there.",
    ]
    let listCalls = 0
    let worktreeDeleteReply: () => Response = () =>
      duxAnswer(
        422,
        {
          "x-dux-reason": "refused",
          "x-dux-done": "worktree",
          "x-dux-field": "delete_branch",
        },
        branchRefused,
      )
    let leftoverDeleteReply: () => Response = () =>
      duxAnswer(500, { "x-dux-reason": "failed", "x-dux-done": "folder-partly" }, partialFolder)
    handler = (url, init) => {
      if (url.includes("/api/v1/projects/p1/worktrees") && init?.method === "DELETE") {
        return worktreeDeleteReply()
      }
      if (url.includes("/api/v1/projects/p1/leftover-folders/delete") && init?.method === "POST") {
        return leftoverDeleteReply()
      }
      if (url.includes("/api/v1/projects/p1/worktrees")) {
        listCalls += 1
        if (listCalls === 1) {
          return new Response(
            JSON.stringify({
              persons: [],
              unknown: [],
              entries: [
                {
                  branch_name: "feat",
                  worktree_path: "/wt/feat",
                  branch: "feat",
                  adoptable: true,
                  reason: null,
                  dirty: false,
                  agent_id: null,
                  being_removed: false,
                  in_use: null,
                },
                {
                  branch_name: "other",
                  worktree_path: "/wt/other",
                  branch: "other",
                  adoptable: true,
                  reason: null,
                  dirty: false,
                  agent_id: null,
                  being_removed: false,
                  in_use: null,
                },
              ],
              leftovers: [
                {
                  path: "/wt/stuck",
                  branches: ["stuck"],
                  undeletable: [],
                  branch_provenance: "created",
                  left_by: "agent",
                  offers_delete: true,
                  in_use: null,
                  folder_present: true,
                },
              ],
            }),
            { status: 200, headers: { "content-type": "application/json" } },
          )
        }
        return duxAnswer(503, { "x-dux-reason": "not-sent" }, unavailable)
      }
      return null
    }

    const mod = await loadStore()
    mod.openAttachWorktree("p1")
    await vi.waitFor(() => expect(mod.getSnapshot().attachWorktreeEntries).toHaveLength(2))

    await mod.deleteProjectWorktree("p1", "/wt/feat", true)
    await vi.waitFor(() => expect(mod.getSnapshot().attachWorktreeError).toEqual(unavailable))
    expect(mod.getSnapshot().attachWorktreeEntries.map((e) => e.worktree_path)).toEqual(["/wt/other"])
    expect(notices).toEqual([{ tone: "warning", message: branchRefused }])

    worktreeDeleteReply = () =>
      duxAnswer(500, { "x-dux-reason": "failed", "x-dux-done": "registration" }, registrationOnly)
    await mod.deleteProjectWorktree("p1", "/wt/other", false)
    await vi.waitFor(() => expect(listCalls).toBe(3))
    expect(mod.getSnapshot().attachWorktreeEntries.map((e) => e.worktree_path)).toEqual(["/wt/other"])

    await mod.deleteLeftoverFolder("p1", "/wt/stuck", [])
    await vi.waitFor(() => expect(listCalls).toBe(4))
    expect(mod.getSnapshot().attachWorktreeLeftovers.map((f) => f.path)).toEqual(["/wt/stuck"])

    const folderGoneBranchKept = [
      "Deleted ",
      chip("/wt/stuck"),
      ", but kept branch ",
      chip("stuck"),
      " because it moved.",
    ]
    leftoverDeleteReply = () =>
      duxAnswer(
        422,
        {
          "x-dux-reason": "refused",
          "x-dux-done": "folder",
          "x-dux-field": "delete_branches",
        },
        folderGoneBranchKept,
      )
    await mod.deleteLeftoverFolder("p1", "/wt/stuck", ["stuck"])
    await vi.waitFor(() => expect(listCalls).toBe(5))
    expect(mod.getSnapshot().attachWorktreeLeftovers).toEqual([])
  })

  it("openChangeBaseBranch preserves project chips on 500 failed and 422 refused", async () => {
    const failed = ["dux could not list the branches of ", chip("alpha"), ": git broke."]
    handler = (url) =>
      url.includes("/api/v1/projects/p1/branches")
        ? duxAnswer(500, { "x-dux-reason": "failed" }, failed)
        : null
    const mod = await loadStore()
    mod.openChangeBaseBranch("p1")
    await vi.waitFor(() =>
      expect(mod.getSnapshot().changeBaseBranchListing).toEqual({
        kind: "failed",
        message: failed,
      }),
    )
  })

  it("inspectProjectPath preserves path chips on 500 failed", async () => {
    const failed = ["dux could not inspect ", chip("/repo/broken"), ": bad HEAD."]
    handler = (url) =>
      url.includes("/api/v1/projects/inspect")
        ? duxAnswer(500, { "x-dux-reason": "failed" }, failed)
        : null
    const mod = await loadStore()
    mod.inspectProjectPath("/repo/broken")
    await vi.waitFor(() => expect(mod.getSnapshot().projectPathInspection?.loading).toBe(false))
    expect(mod.getSnapshot().projectPathInspection?.error).toEqual(failed)
  })

  it("loadProjectWorktreeCounts clears old numbers to null on 503 not-sent so old counts are never presented as current", async () => {
    handler = (url) =>
      url.includes("/api/v1/projects/worktree-counts")
        ? new Response(JSON.stringify({ counts: { p1: 3 } }), {
            status: 200,
            headers: { "content-type": "application/json" },
          })
        : null
    const mod = await loadStore()
    mod.loadProjectWorktreeCounts()
    await vi.waitFor(() => expect(mod.getSnapshot().projectWorktreeCounts).toEqual({ p1: 3 }))

    handler = (url) =>
      url.includes("/api/v1/projects/worktree-counts")
        ? duxAnswer(503, { "x-dux-reason": "not-sent" }, ["dux's engine is not running."])
        : null
    mod.loadProjectWorktreeCounts()
    await vi.waitFor(() => expect(mod.getSnapshot().projectWorktreeCounts).toBeNull())
  })

  it("ignores a late worktree-counts reply or failure once a newer read has answered", async () => {
    let resolveLateOk: (r: Response) => void = () => {}
    let resolveLateFail: (r: Response) => void = () => {}
    let call = 0
    handler = (url) => {
      if (!url.includes("/api/v1/projects/worktree-counts")) return null
      call += 1
      if (call === 1) return new Promise<Response>((r) => (resolveLateOk = r))
      if (call === 2) {
        return new Response(JSON.stringify({ counts: { p1: 5 } }), {
          status: 200,
          headers: { "content-type": "application/json" },
        })
      }
      if (call === 3) return new Promise<Response>((r) => (resolveLateFail = r))
      return new Response(JSON.stringify({ counts: { p1: 7 } }), {
        status: 200,
        headers: { "content-type": "application/json" },
      })
    }
    const mod = await loadStore()
    mod.loadProjectWorktreeCounts()
    mod.loadProjectWorktreeCounts()
    await vi.waitFor(() => expect(mod.getSnapshot().projectWorktreeCounts).toEqual({ p1: 5 }))

    resolveLateOk(
      new Response(JSON.stringify({ counts: { p1: 1 } }), {
        status: 200,
        headers: { "content-type": "application/json" },
      }),
    )
    await new Promise((r) => setTimeout(r, 20))
    expect(mod.getSnapshot().projectWorktreeCounts).toEqual({ p1: 5 })

    mod.loadProjectWorktreeCounts()
    mod.loadProjectWorktreeCounts()
    await vi.waitFor(() => expect(mod.getSnapshot().projectWorktreeCounts).toEqual({ p1: 7 }))

    resolveLateFail(
      duxAnswer(503, { "x-dux-reason": "not-sent" }, ["dux's engine is not running."]),
    )
    await new Promise((r) => setTimeout(r, 20))
    expect(mod.getSnapshot().projectWorktreeCounts).toEqual({ p1: 7 })
  })

  it("retries failed worktree counts when the app reconnects, and stops once they succeed", async () => {
    let countsCalls = 0
    let mode: "initial" | "fail" | "recover" = "initial"
    handler = (url) => {
      if (!url.includes("/api/v1/projects/worktree-counts")) return null
      countsCalls += 1
      if (mode === "initial") {
        return new Response(JSON.stringify({ counts: { p1: 2 } }), {
          status: 200,
          headers: { "content-type": "application/json" },
        })
      }
      if (mode === "fail") {
        return duxAnswer(503, { "x-dux-reason": "not-sent" }, ["dux's engine is not running."])
      }
      return new Response(JSON.stringify({ counts: { p1: 4 } }), {
        status: 200,
        headers: { "content-type": "application/json" },
      })
    }
    const mod = await loadStore()
    // Consume the initial socket open before testing a reconnect.
    mod.eventsSocket.onOpen()

    mod.loadProjectWorktreeCounts()
    await vi.waitFor(() => expect(mod.getSnapshot().projectWorktreeCounts).toEqual({ p1: 2 }))

    mode = "fail"
    mod.loadProjectWorktreeCounts()
    await vi.waitFor(() => expect(mod.getSnapshot().projectWorktreeCounts).toBeNull())
    expect(countsCalls).toBe(2)

    mode = "recover"
    mod.eventsSocket.onOpen()
    await vi.waitFor(() => expect(mod.getSnapshot().projectWorktreeCounts).toEqual({ p1: 4 }))
    expect(countsCalls).toBe(3)

    mod.eventsSocket.onOpen()
    await new Promise((r) => setTimeout(r, 20))
    expect(countsCalls).toBe(3)
  })
})

describe("missing subjects vs passing failures", () => {
  it("prunes an added tab only on 404 unknown/session, never on 404 unknown/route or 503 not-sent", async () => {
    let sessionAnswer: () => Response = () =>
      duxAnswer(503, { "x-dux-reason": "not-sent" }, ["dux's engine is not running."])
    handler = (url, init) => {
      if (url === "/api/v1/sessions/s1/tabs" && init?.method === "POST") {
        return new Response(JSON.stringify({ tab_id: "t-new" }), {
          status: 201,
          headers: { "content-type": "application/json" },
        })
      }
      if (url === "/api/v1/sessions/s1" && (init?.method ?? "GET") === "GET") {
        return sessionAnswer()
      }
      return null
    }
    const mod = await loadStore()
    mod.addTab("s1")
    await vi.waitFor(() =>
      expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "agent", sessionId: "s1", tabId: "t-new" }),
    )

    mod.eventsSocket.onEvent({
      event: "workspace",
      rev: 2,
      workspace: { ...SPINE, rev: 2 },
    } as never)
    await new Promise((r) => setTimeout(r, 20))
    expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "agent", sessionId: "s1", tabId: "t-new" })

    sessionAnswer = () =>
      duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "route" }, ["Unknown route."])
    mod.eventsSocket.onEvent({
      event: "workspace",
      rev: 3,
      workspace: { ...SPINE, rev: 3 },
    } as never)
    await new Promise((r) => setTimeout(r, 20))
    expect(mod.getSnapshot().selectedTarget).toEqual({ kind: "agent", sessionId: "s1", tabId: "t-new" })

    sessionAnswer = () =>
      duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "session" }, ["That session is not there."])
    mod.eventsSocket.onEvent({
      event: "workspace",
      rev: 4,
      workspace: { ...SPINE, rev: 4 },
    } as never)
    await vi.waitFor(() =>
      expect(mod.getSnapshot().selectedTarget).not.toEqual({ kind: "agent", sessionId: "s1", tabId: "t-new" }),
    )
  })

  it("classifies startup log 404 unknown/startup-log as missing with chips, and 503 not-sent as retryable", async () => {
    const missingLog = [
      "There is no startup command log named ",
      chip("gone.log"),
      ". Refresh the list to see what exists now.",
    ]
    const unreachable = ["dux's engine could not be reached. Try again."]
    let phase: "list-503" | "list-ok" | "log-404" = "list-503"
    handler = (url) => {
      if (url.includes("/startup-logs/content")) {
        return duxAnswer(
          404,
          { "x-dux-reason": "unknown", "x-dux-subject": "startup-log" },
          missingLog,
        )
      }
      if (url.includes("/startup-logs")) {
        if (phase === "list-503") {
          return duxAnswer(503, { "x-dux-reason": "not-sent" }, unreachable)
        }
        return new Response(
          JSON.stringify({
            entries: [{ name: "gone.log", modified_at: null }],
            selected: { name: "gone.log", content: "ok" },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        )
      }
      return null
    }
    const mod = await loadStore()
    mod.openStartupLogs("s1")
    await vi.waitFor(() => expect(mod.getSnapshot().startupLogsLoading).toBe(false))
    expect(mod.getSnapshot().startupLogsError).toEqual(unreachable)
    expect(mod.getSnapshot().startupLogsErrorKind).toBe("retryable")

    phase = "list-ok"
    mod.retryStartupLogs()
    await vi.waitFor(() => expect(mod.getSnapshot().startupLogsEntries).toHaveLength(1))
    expect(mod.getSnapshot().startupLogsError).toBeNull()

    phase = "log-404"
    mod.selectStartupLog("gone.log")
    await vi.waitFor(() => expect(mod.getSnapshot().startupLogsLoading).toBe(false))
    expect(mod.getSnapshot().startupLogsError).toEqual(missingLog)
    expect(mod.getSnapshot().startupLogsErrorKind).toBe("missing")
  })

  it("tells release notes missing, unavailable and failed once in the dialog and suppresses server release-notes-fetch status on first try and every retry", async () => {
    const missingTag = [
      "GitHub has no published release for tag ",
      chip("v1.2.3"),
      ", so there are no release notes to show.",
    ]
    const transient = ["dux could not fetch the release notes right now. Try again."]
    const crashed = ["dux could not fetch the release notes because its background work stopped unexpectedly."]
    let mode: "missing" | "unavailable" | "failed" = "missing"
    handler = (url) => {
      if (!url.includes("/api/v1/release-notes")) return null
      if (mode === "missing") {
        return duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "release-notes" }, missingTag)
      }
      if (mode === "unavailable") {
        return duxAnswer(503, { "x-dux-reason": "unavailable" }, transient)
      }
      return duxAnswer(500, { "x-dux-reason": "failed" }, crashed)
    }

    const mod = await loadStore()
    const replayStatus = (tone: string, message: string) => {
      mod.eventsSocket.onEvent({
        event: "status",
        key: "release-notes-fetch",
        tone,
        message,
      } as never)
    }

    mod.openReleaseNotes()
    replayStatus("busy", "Fetching the release notes from GitHub...")
    replayStatus("error", proseText(missingTag))
    await vi.waitFor(() => expect(mod.getSnapshot().firstLoad?.loading).toBe(false))
    expect(mod.getSnapshot().firstLoad?.error).toEqual(missingTag)
    expect(mod.getSnapshot().firstLoad?.errorKind).toBe("missing")
    expect(notices).toEqual([])

    mode = "unavailable"
    mod.openReleaseNotes()
    replayStatus("busy", "Fetching the release notes from GitHub...")
    replayStatus("error", proseText(transient))
    await vi.waitFor(() => expect(mod.getSnapshot().firstLoad?.loading).toBe(false))
    expect(mod.getSnapshot().firstLoad?.error).toEqual(transient)
    expect(mod.getSnapshot().firstLoad?.errorKind).toBe("retryable")
    expect(notices).toEqual([])

    mode = "failed"
    mod.openReleaseNotes()
    replayStatus("busy", "Fetching the release notes from GitHub...")
    replayStatus("error", proseText(crashed))
    await vi.waitFor(() => expect(mod.getSnapshot().firstLoad?.loading).toBe(false))
    expect(mod.getSnapshot().firstLoad?.error).toEqual(crashed)
    expect(mod.getSnapshot().firstLoad?.errorKind).toBe("failed")
    expect(notices).toEqual([])
  })

  it("tells a failed release-notes read once in a notice after the dialog was closed", async () => {
    const unavailable = [
      "dux could not fetch the release notes for ",
      chip("v1.2.3"),
      ". Try again.",
    ]
    const missingTag = [
      "GitHub has no published release for tag ",
      chip("v1.2.3"),
      ", so there are no release notes to show.",
    ]
    let resolveNotes: (r: Response) => void = () => {}
    handler = (url) => {
      if (!url.includes("/api/v1/release-notes")) return null
      return new Promise<Response>((resolve) => (resolveNotes = resolve))
    }

    const mod = await loadStore()
    const replayStatus = (tone: string, message: string) => {
      mod.eventsSocket.onEvent({
        event: "status",
        key: "release-notes-fetch",
        tone,
        message,
      } as never)
    }

    mod.openReleaseNotes()
    mod.closeFirstLoad()
    expect(mod.getSnapshot().firstLoad).toBeNull()
    replayStatus("busy", "Fetching the release notes from GitHub...")
    replayStatus("error", proseText(unavailable))
    resolveNotes(duxAnswer(503, { "x-dux-reason": "unavailable" }, unavailable))
    await vi.waitFor(() => expect(notices).toHaveLength(1))
    expect(notices[0]).toEqual({ tone: "error", message: unavailable })

    notices.length = 0
    mod.openReleaseNotes()
    mod.closeFirstLoad()
    replayStatus("error", proseText(missingTag))
    resolveNotes(
      duxAnswer(
        404,
        { "x-dux-reason": "unknown", "x-dux-subject": "release-notes" },
        missingTag,
      ),
    )
    await vi.waitFor(() => expect(notices).toHaveLength(1))
    expect(notices[0]).toEqual({ tone: "info", message: missingTag })

    notices.length = 0
    mod.openReleaseNotes()
    mod.openWelcomeScreen()
    replayStatus("error", proseText(unavailable))
    resolveNotes(duxAnswer(503, { "x-dux-reason": "unavailable" }, unavailable))
    await vi.waitFor(() => expect(notices).toHaveLength(1))
    expect(notices[0]).toEqual({ tone: "error", message: unavailable })
    expect(mod.getSnapshot().firstLoad?.screen).toBe("welcome")
  })

  it("shows only the second answer when release notes are reopened before the first fetch answers", async () => {
    const resolvers: Array<(r: Response) => void> = []
    handler = (url) => {
      if (!url.includes("/api/v1/release-notes")) return null
      return new Promise<Response>((resolve) => {
        resolvers.push(resolve)
      })
    }

    const mod = await loadStore()
    mod.openReleaseNotes()
    await vi.waitFor(() => expect(resolvers).toHaveLength(1))

    mod.closeFirstLoad()
    mod.openReleaseNotes()
    await vi.waitFor(() => expect(resolvers).toHaveLength(2))

    // The second fetch answers first; the late failure of the first must not overwrite it or toast.
    resolvers[1]!(
      new Response(
        JSON.stringify({ version: "v1.2.3", paragraphs: ["Second notes."], sections: [] }),
        { status: 200, headers: { "content-type": "application/json" } },
      ),
    )
    await vi.waitFor(() => expect(mod.getSnapshot().firstLoad?.loading).toBe(false))
    expect(mod.getSnapshot().firstLoad?.notes?.paragraphs).toEqual(["Second notes."])

    resolvers[0]!(duxAnswer(503, { "x-dux-reason": "unavailable" }, ["First failed."]))
    await new Promise((r) => setTimeout(r, 20))
    expect(mod.getSnapshot().firstLoad?.notes?.paragraphs).toEqual(["Second notes."])
    expect(mod.getSnapshot().firstLoad?.error).toBeNull()
    expect(notices).toEqual([])

    // Reopen again: late success from the first fetch must not clobber the second fetch's answer.
    mod.closeFirstLoad()
    mod.openReleaseNotes()
    await vi.waitFor(() => expect(resolvers).toHaveLength(3))
    mod.closeFirstLoad()
    mod.openReleaseNotes()
    await vi.waitFor(() => expect(resolvers).toHaveLength(4))

    resolvers[2]!(
      new Response(
        JSON.stringify({ version: "v1.2.3", paragraphs: ["Stale first."], sections: [] }),
        { status: 200, headers: { "content-type": "application/json" } },
      ),
    )
    await new Promise((r) => setTimeout(r, 20))
    expect(mod.getSnapshot().firstLoad?.loading).toBe(true)
    expect(mod.getSnapshot().firstLoad?.notes).toBeNull()

    resolvers[3]!(
      new Response(
        JSON.stringify({ version: "v1.2.3", paragraphs: ["Fresh second."], sections: [] }),
        { status: 200, headers: { "content-type": "application/json" } },
      ),
    )
    await vi.waitFor(() => expect(mod.getSnapshot().firstLoad?.loading).toBe(false))
    expect(mod.getSnapshot().firstLoad?.notes?.paragraphs).toEqual(["Fresh second."])
  })

  it("forgets suppression of release-notes-fetch status once the read ends so a later notice is shown", async () => {
    let resolveNotes: (r: Response) => void = () => {}
    handler = (url) => {
      if (!url.includes("/api/v1/release-notes")) return null
      return new Promise<Response>((resolve) => {
        resolveNotes = resolve
      })
    }

    const mod = await loadStore()
    mod.openReleaseNotes()
    mod.eventsSocket.onEvent({
      event: "status",
      key: "release-notes-fetch",
      tone: "busy",
      message: "Fetching the release notes from GitHub...",
    } as never)
    expect(notices).toEqual([])

    resolveNotes(
      new Response(
        JSON.stringify({ version: "v1.2.3", paragraphs: ["Notes."], sections: [] }),
        { status: 200, headers: { "content-type": "application/json" } },
      ),
    )
    await vi.waitFor(() => expect(mod.getSnapshot().firstLoad?.loading).toBe(false))

    mod.eventsSocket.onEvent({
      event: "status",
      key: "release-notes-fetch",
      tone: "error",
      message: "Later release notes failure from another surface.",
    } as never)
    expect(notices).toEqual([
      { tone: "error", message: "Later release notes failure from another surface." },
    ])
  })

  it("tells a release-notes failure once in both arrival orders on first try and retry, and cleans up suppression afterwards", async () => {
    const transient = ["dux could not fetch the release notes right now. Try again."]
    const missing = [
      "GitHub has no published release for tag ",
      chip("v1.2.3"),
      ", so there are no release notes to show.",
    ]
    let resolveNotes: (r: Response) => void = () => {}
    handler = (url) => {
      if (!url.includes("/api/v1/release-notes")) return null
      return new Promise<Response>((resolve) => {
        resolveNotes = resolve
      })
    }

    const mod = await loadStore()
    const sendStatus = (tone: string, message: string) => {
      mod.eventsSocket.onEvent({
        event: "status",
        key: "release-notes-fetch",
        tone,
        message,
      } as never)
    }
    // After a read completes, neither a busy nor an error status from a later
    // separate read may be swallowed by stale suppression entries.
    const expectLaterSeparateReadTold = (label: string) => {
      const before = notices.length
      sendStatus("busy", `Busy for ${label}`)
      sendStatus("error", `Error for ${label}`)
      expect(notices.slice(before)).toEqual([
        { tone: "busy", message: `Busy for ${label}` },
        { tone: "error", message: `Error for ${label}` },
      ])
    }

    // Order A: websocket status arrives BEFORE the HTTP answer (first try + retry, open dialog).
    mod.openReleaseNotes()
    sendStatus("busy", "Fetching the release notes from GitHub...")
    sendStatus("error", proseText(transient))
    expect(mod.getSnapshot().firstLoad?.loading).toBe(true)
    expect(notices).toEqual([])
    resolveNotes(duxAnswer(503, { "x-dux-reason": "unavailable" }, transient))
    await vi.waitFor(() => expect(mod.getSnapshot().firstLoad?.loading).toBe(false))
    expect(mod.getSnapshot().firstLoad?.error).toEqual(transient)
    expect(mod.getSnapshot().firstLoad?.errorKind).toBe("retryable")
    expect(notices).toEqual([])
    expectLaterSeparateReadTold("after status-first first try")

    notices.length = 0
    mod.openReleaseNotes()
    sendStatus("busy", "Fetching the release notes from GitHub...")
    sendStatus("error", proseText(missing))
    expect(mod.getSnapshot().firstLoad?.loading).toBe(true)
    expect(notices).toEqual([])
    resolveNotes(
      duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "release-notes" }, missing),
    )
    await vi.waitFor(() => expect(mod.getSnapshot().firstLoad?.loading).toBe(false))
    expect(mod.getSnapshot().firstLoad?.error).toEqual(missing)
    expect(mod.getSnapshot().firstLoad?.errorKind).toBe("missing")
    expect(notices).toEqual([])
    expectLaterSeparateReadTold("after status-first retry")

    // Status-first when the dialog closed before the HTTP answer arrived: told once as a notice.
    notices.length = 0
    mod.openReleaseNotes()
    mod.closeFirstLoad()
    sendStatus("busy", "Fetching the release notes from GitHub...")
    sendStatus("error", proseText(transient))
    expect(notices).toEqual([])
    resolveNotes(duxAnswer(503, { "x-dux-reason": "unavailable" }, transient))
    await vi.waitFor(() => expect(notices).toHaveLength(1))
    expect(notices[0]).toEqual({ tone: "error", message: transient })
    expectLaterSeparateReadTold("after status-first closed dialog")

    // Order B: HTTP answer arrives BEFORE the websocket status (first try + retry, open dialog).
    notices.length = 0
    mod.openReleaseNotes()
    sendStatus("busy", "Fetching the release notes from GitHub...")
    resolveNotes(duxAnswer(503, { "x-dux-reason": "unavailable" }, transient))
    await vi.waitFor(() => expect(mod.getSnapshot().firstLoad?.loading).toBe(false))
    expect(mod.getSnapshot().firstLoad?.error).toEqual(transient)
    expect(notices).toEqual([])
    sendStatus("error", proseText(transient))
    expect(notices).toEqual([])
    expectLaterSeparateReadTold("after answer-first first try")

    notices.length = 0
    mod.openReleaseNotes()
    sendStatus("busy", "Fetching the release notes from GitHub...")
    resolveNotes(
      duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "release-notes" }, missing),
    )
    await vi.waitFor(() => expect(mod.getSnapshot().firstLoad?.loading).toBe(false))
    expect(mod.getSnapshot().firstLoad?.error).toEqual(missing)
    expect(notices).toEqual([])
    sendStatus("error", proseText(missing))
    expect(notices).toEqual([])
    expectLaterSeparateReadTold("after answer-first retry")

    // Answer-first when the dialog closed before the HTTP answer arrived: told once as a notice.
    notices.length = 0
    mod.openReleaseNotes()
    mod.closeFirstLoad()
    resolveNotes(duxAnswer(503, { "x-dux-reason": "unavailable" }, transient))
    await vi.waitFor(() => expect(notices).toHaveLength(1))
    expect(notices[0]).toEqual({ tone: "error", message: transient })
    sendStatus("error", proseText(transient))
    expect(notices).toHaveLength(1)
    expectLaterSeparateReadTold("after answer-first closed dialog")
  })

  it("keeps other suppressed operation notices suppressed across repeated non-busy status events", async () => {
    handler = (url, init) => {
      if (url.includes("/api/v1/sessions/s1/git/push") && init?.method === "POST") {
        return new Response(
          JSON.stringify({
            id: "op-push-1",
            kind: "session.push",
            state: "failed",
            message: "Push rejected.",
          }),
          {
            status: 202,
            headers: {
              "content-type": "application/json",
              "x-dux-operation": "op-push-1",
            },
          },
        )
      }
      return null
    }

    const mod = await loadStore()
    await mod.pushAgentBranch("s1")
    expect(notices).toEqual([{ tone: "error", message: "Push rejected." }])

    // First and repeated final status events for the same operation stay suppressed.
    mod.eventsSocket.onEvent({
      event: "status",
      key: "op-push-1",
      tone: "error",
      message: "Push rejected.",
    } as never)
    mod.eventsSocket.onEvent({
      event: "status",
      key: "op-push-1",
      tone: "error",
      message: "Push rejected.",
    } as never)
    expect(notices).toHaveLength(1)
  })

  it("stops following a clone operation on 404 unknown/operation, but keeps waiting on 404 unknown/route and 503 unavailable", async () => {
    const replies: Response[] = [
      duxAnswer(503, { "x-dux-reason": "unavailable" }, ["Temporarily unavailable."]),
      duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "route" }, ["Unknown route."]),
      duxAnswer(
        404,
        { "x-dux-reason": "unknown", "x-dux-subject": "operation" },
        ["That operation is no longer recorded."],
      ),
    ]
    let opCalls = 0
    handler = (url, init) => {
      if (url.endsWith("/api/v1/browse")) {
        return new Response(JSON.stringify({ path: "/home/u", entries: [] }), {
          status: 200,
          headers: { "content-type": "application/json" },
        })
      }
      if (url.endsWith("/api/v1/projects") && init?.method === "POST") {
        return new Response(
          JSON.stringify({ id: "op-clone", kind: "project.add", state: "running", message: "", created: [] }),
          {
            status: 202,
            headers: {
              "content-type": "application/json",
              location: "/api/v1/operations/op-clone",
              "x-dux-operation": "op-clone",
            },
          },
        )
      }
      if (url.includes("/api/v1/operations/op-clone")) {
        opCalls += 1
        return replies.shift() ?? duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "operation" }, ["Gone."])
      }
      return null
    }
    vi.useFakeTimers({ shouldAdvanceTime: true })
    try {
      const mod = await loadStore()
      mod.openCloneProject()
      mod.setCloneProjectUrl("https://example.com/owner/repo.git")
      mod.setCloneProjectPath("/home/u/repo")
      mod.setCloneProjectName("fixer")
      mod.submitCloneProject()

      await vi.waitFor(() => expect(opCalls).toBe(1))
      expect(mod.getSnapshot().pendingCreateFocus).not.toBeNull()

      await vi.advanceTimersByTimeAsync(2500)
      await vi.waitFor(() => expect(opCalls).toBe(2))
      expect(mod.getSnapshot().pendingCreateFocus).not.toBeNull()

      await vi.advanceTimersByTimeAsync(2500)
      await vi.waitFor(() => expect(opCalls).toBe(3))
      await vi.waitFor(() => expect(mod.getSnapshot().pendingCreateFocus).toBeNull())
    } finally {
      vi.useRealTimers()
    }
  })
})
