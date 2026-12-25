import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

// Loaded once at collection, where no test timeout applies and, with no window
// stubbed yet, the store boots nothing. Its first load is by far the slowest
// step in the file; left to the first test, a busy machine pushes that test
// past its timeout. Every test still imports its own fresh instance after
// `vi.resetModules`.
import "./store"
import { FakeWebSocket } from "@/test/fakeWebSocket"

// Exercises the store's add-project slice: the `runBrowse` staleness guard (a
// late browse reply must not repopulate a closed picker), the `initProject`
// wire contract (POST body carries `init_repo: true`), the `addProjectIntent`
// set/clear lifecycle, that inspections fire only on explicit selection (never
// as a side effect of browsing), and which refusals the add toasts.

const { notifyErrorMock, notifyWarningMock } = vi.hoisted(() => ({
  notifyErrorMock: vi.fn(),
  notifyWarningMock: vi.fn(),
}))

vi.mock("./notify", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./notify")>()),
  notifyError: notifyErrorMock,
  notifyWarning: notifyWarningMock,
}))

interface Deferred {
  resolve: (value: unknown) => void
  reject: (reason: unknown) => void
  promise: Promise<unknown>
}

function defer(): Deferred {
  let resolve!: (value: unknown) => void
  let reject!: (reason: unknown) => void
  const promise = new Promise<unknown>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { resolve, reject, promise }
}

function jsonResponse(body: unknown) {
  return {
    ok: true,
    status: 200,
    json: async () => body,
    text: async () => JSON.stringify(body),
    headers: { get: () => null },
  }
}

// In-flight browse GETs, in call order; tests resolve them explicitly.
let pendingBrowse: Deferred[] = []
let inspectedPaths: string[] = []
let createBodies: unknown[] = []
// `bare` sends the reason in its header alone, with no body.
let createRefusal: { status: number; text: string; reason?: string; bare?: boolean } | null = null
// The add never reaches the server.
let createUnreached = false
// dux takes the add under a record that is still running, answered with a 202.
let createRunning = false

// The add's record, as `GET /api/v1/operations/op-add` reads it. A read asked
// to wait is held while the record runs, as the server holds it, and answered
// the moment the record ends.
let addRecord: { state: string; created: string[] } = { state: "running", created: [] }
let heldRecordReads: (() => void)[] = []
function endAddRecord(next: { state: string; created: string[] }) {
  addRecord = next
  for (const answer of heldRecordReads.splice(0)) answer()
}
function addRecordReply() {
  return jsonResponse({ id: "op-add", kind: "project.add", message: "", ...addRecord })
}

function refusalResponse(status: number, text: string, reason: string | null = null, bare = false) {
  return {
    ok: false,
    status,
    text: async () =>
      reason === null || bare ? text : JSON.stringify({ error: reason, message: text }),
    headers: { get: (name: string) => (name === "x-dux-reason" ? reason : null) },
  }
}

const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
  const u = String(url)
  if (u.includes("/api/v1/browse")) {
    const d = defer()
    pendingBrowse.push(d)
    return d.promise as unknown as Response
  }
  if (u.includes("/api/v1/projects/inspect")) {
    const m = u.match(/[?&]path=([^&]+)/)
    inspectedPaths.push(m ? decodeURIComponent(m[1]) : "")
    return jsonResponse({
      kind: "plain",
      current_branch: null,
      warning: null,
      has_commits: false,
      gitignore_candidates: ["node_modules"],
    }) as unknown as Response
  }
  if (u.includes("/api/v1/operations/op-add")) {
    if (addRecord.state !== "running") return addRecordReply() as unknown as Response
    return new Promise<Response>((resolve) =>
      heldRecordReads.push(() => resolve(addRecordReply() as unknown as Response)),
    )
  }
  if (u.endsWith("/api/v1/projects") && init?.method === "POST") {
    createBodies.push(JSON.parse(String(init.body)))
    if (createUnreached) throw new TypeError("Failed to fetch")
    if (createRunning) {
      const body = JSON.stringify({ id: "op-add", kind: "project.add", state: "running", message: "", created: [] })
      return {
        ok: true,
        status: 202,
        text: async () => body,
        headers: { get: (name: string) => (name === "x-dux-operation" ? "op-add" : null) },
      } as unknown as Response
    }
    if (createRefusal) {
      return refusalResponse(
        createRefusal.status,
        createRefusal.text,
        createRefusal.reason ?? null,
        createRefusal.bare,
      ) as unknown as Response
    }
    return { ...jsonResponse({ id: "p-new" }), status: 201 } as unknown as Response
  }
  throw new Error(`unexpected fetch: ${u}`)
})

beforeEach(() => {
  pendingBrowse = []
  inspectedPaths = []
  createBodies = []
  createRefusal = null
  createUnreached = false
  createRunning = false
  addRecord = { state: "running", created: [] }
  heldRecordReads = []
  notifyErrorMock.mockClear()
  notifyWarningMock.mockClear()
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
    expect(mod.getSnapshot().booted).toBe(true)
  })
  return mod
}

// Flush the fetch promise chain.
const tick = () => new Promise((r) => setTimeout(r, 0))

describe("add-project slice", () => {
  it("drops a late browse reply once the picker has closed (staleness guard)", async () => {
    const mod = await loadStore()
    mod.openAddProject()
    expect(pendingBrowse.length).toBe(1)
    mod.closeAddProject()
    pendingBrowse[0].resolve(
      jsonResponse({
        path: "/home/u",
        entries: [{ path: "/home/u/x", label: "x/", is_git_repo: false }],
      }),
    )
    // The reply resolves through browseApi's json() before the store guard.
    await tick()
    await tick()
    const snap = mod.getSnapshot()
    expect(snap.addProjectOpen).toBe(false)
    expect(snap.browseEntries).toEqual([])
  })

  it("initProject posts init_repo: true (the wire contract)", async () => {
    const mod = await loadStore()
    mod.initProject("/home/u/plain", "My Folder")
    await tick()
    expect(createBodies).toEqual([
      { path: "/home/u/plain", name: "My Folder", init_repo: true },
    ])
  })

  // An answer is the request's to show: the status stream does not repeat it.
  it("toasts a reasonless 422 once itself", async () => {
    createRefusal = {
      status: 422,
      text: "Initialized the repository, but couldn't create the initial commit.",
    }
    const mod = await loadStore()
    mod.initProject("/home/u/plain", "My Folder")
    await tick()
    await tick()
    expect(notifyErrorMock).toHaveBeenCalledTimes(1)
    expect(notifyErrorMock).toHaveBeenCalledWith(
      "Initialized the repository, but couldn't create the initial commit.",
    )
  })

  it("toasts once a 422 the server refused before it started", async () => {
    createRefusal = { status: 422, text: "That folder is already a project.", reason: "refused" }
    const mod = await loadStore()
    mod.initProject("/home/u/plain", "My Folder")
    await tick()
    await tick()
    expect(notifyErrorMock).toHaveBeenCalledTimes(1)
    expect(notifyErrorMock).toHaveBeenCalledWith("That folder is already a project.")
  })

  // An add that changes the folder first closes its dialog at once, and says
  // what came of it in the words it always did.
  it.each([
    ["a fetch that never reached the server", null, "Could not reach the server."],
    [
      "a plain error",
      { status: 500, text: "the change was made, but its operation record did not come back" },
      "the change was made, but its operation record did not come back",
    ],
  ] as const)("toasts %s as the error it always was", async (_, refusal, said) => {
    if (refusal === null) createUnreached = true
    else createRefusal = refusal
    const mod = await loadStore()
    mod.initProject("/home/u/plain", "My Folder")
    await tick()
    await tick()
    expect(notifyErrorMock.mock.calls).toEqual([[said]])
    expect(notifyWarningMock).not.toHaveBeenCalled()
  })

  // Before the dialogs waited, this answer was left to the status stream and shown nowhere.
  it("toasts a reasonless 422 with no sentence once, saying in a full sentence that dux did not add the project and did not say why", async () => {
    createRefusal = { status: 422, text: "" }
    const mod = await loadStore()
    mod.initProject("/home/u/plain", "My Folder")
    await tick()
    await tick()
    expect(notifyErrorMock.mock.calls).toEqual([
      ["dux did not add the project and did not say why. Try again."],
    ])
    expect(notifyWarningMock).not.toHaveBeenCalled()
  })

  it("toasts a 422 with a reason and no sentence as the notice it always had", async () => {
    createRefusal = { status: 422, text: "", reason: "refused", bare: true }
    const mod = await loadStore()
    mod.initProject("/home/u/plain", "My Folder")
    await tick()
    await tick()
    expect(notifyErrorMock.mock.calls).toEqual([["request failed (422)"]])
    expect(notifyWarningMock).not.toHaveBeenCalled()
  })

  it("toasts every other add refusal", async () => {
    createRefusal = { status: 400, text: "that path is inside a repository" }
    const mod = await loadStore()
    mod.initProject("/home/u/plain", "My Folder")
    await tick()
    await tick()
    expect(notifyErrorMock).toHaveBeenCalledWith(
      "that path is inside a repository",
    )
  })

  it("openAddProjectForInit sets the intent and close clears it", async () => {
    const mod = await loadStore()
    mod.openAddProjectForInit()
    expect(mod.getSnapshot().addProjectIntent).toBe("init")
    expect(mod.getSnapshot().addProjectOpen).toBe(true)
    mod.closeAddProject()
    expect(mod.getSnapshot().addProjectIntent).toBe("add")
    // A plain open never inherits the stale intent.
    mod.openAddProject()
    expect(mod.getSnapshot().addProjectIntent).toBe("add")
  })

  it("inspects only on explicit selection, never as a side effect of browsing", async () => {
    const mod = await loadStore()
    mod.openAddProject()
    pendingBrowse[0].resolve(
      jsonResponse({
        path: "/home/u",
        entries: [{ path: "/home/u/x", label: "x/", is_git_repo: false }],
      }),
    )
    await tick()
    await tick()
    mod.browseDir("/home/u/x")
    expect(inspectedPaths).toEqual([])

    mod.inspectProjectPath("/home/u/x")
    await tick()
    expect(inspectedPaths).toEqual(["/home/u/x"])
    const inspection = mod.getSnapshot().projectPathInspection
    expect(inspection).toMatchObject({
      path: "/home/u/x",
      kind: "plain",
      gitignoreCandidates: ["node_modules"],
      hasCommits: false,
      loading: false,
    })
  })

  it("keeps chips from dux's sentence when browsing fails", async () => {
    const { chip } = await import("./prose")
    const { duxAnswer } = await import("@/test/duxAnswer")
    const mod = await loadStore()
    mod.openAddProject()
    const sentence = [chip("/too/long"), " is longer than the 4096 character limit."]
    pendingBrowse[0].resolve(
      duxAnswer(400, { "x-dux-reason": "invalid", "x-dux-field": "path" }, sentence),
    )
    await tick()
    await tick()
    expect(notifyErrorMock).toHaveBeenCalledTimes(1)
    expect(notifyErrorMock).toHaveBeenCalledWith(sentence)
  })

  // The New agent dialog reads these to tell the project this browser's add
  // made from one that appears for any other reason.
  describe("what an add made", () => {
    it("names the project an add answered at once made, under the add's count", async () => {
      const mod = await loadStore()
      void mod.addProject("/home/u/repo", "Repo")
      expect(mod.getSnapshot().projectAddsSent).toBe(1)
      await vi.waitFor(() => expect(mod.getSnapshot().projectAddMade).toEqual({ add: 1, id: "p-new" }))
    })

    it.each([
      ["checking out", "addProjectCheckoutDefault"],
      ["the first commit", "addProjectCreateInitialCommit"],
      ["creating a repository", "initProject"],
    ] as const)("follows an add by %s to its end and names the project it made", async (_, add) => {
      createRunning = true
      const mod = await loadStore()
      mod.openNewAgentPicker()
      mod[add]("/home/u/repo", "Repo")
      await tick()
      await tick()
      expect(heldRecordReads).toHaveLength(1)
      expect(mod.getSnapshot().projectAddMade).toBeNull()
      endAddRecord({ state: "succeeded", created: ["p-late"] })
      await vi.waitFor(() => expect(mod.getSnapshot().projectAddMade).toEqual({ add: 1, id: "p-late" }))
    })

    it("does not read the record while the New agent dialog is closed", async () => {
      createRunning = true
      const mod = await loadStore()
      mod.initProject("/home/u/plain", "Plain")
      await vi.waitFor(() => expect(createBodies).toHaveLength(1))
      await tick()
      await tick()
      expect(heldRecordReads).toHaveLength(0)
    })

    it("names nothing for an add whose record fails", async () => {
      createRunning = true
      const mod = await loadStore()
      mod.openNewAgentPicker()
      mod.initProject("/home/u/plain", "Plain")
      await vi.waitFor(() => expect(heldRecordReads).toHaveLength(1))
      // A record that names a project, for its state to be what keeps it out.
      endAddRecord({ state: "failed", created: ["p-ghost"] })
      await tick()
      await tick()
      expect(mod.getSnapshot().projectAddMade).toBeNull()
    })

    it("names nothing for a refused add, and counts it", async () => {
      createRefusal = { status: 400, text: "that path is inside a repository" }
      const mod = await loadStore()
      mod.initProject("/home/u/plain", "Plain")
      await vi.waitFor(() => expect(notifyErrorMock).toHaveBeenCalled())
      expect(mod.getSnapshot().projectAddsSent).toBe(1)
      expect(mod.getSnapshot().projectAddMade).toBeNull()
    })

    it("keeps the later add's project when an earlier add ends after it", async () => {
      createRunning = true
      const mod = await loadStore()
      mod.openNewAgentPicker()
      mod.initProject("/home/u/first", "First")
      await vi.waitFor(() => expect(heldRecordReads).toHaveLength(1))
      createRunning = false
      void mod.addProject("/home/u/second", "Second")
      await vi.waitFor(() => expect(mod.getSnapshot().projectAddMade).toEqual({ add: 2, id: "p-new" }))
      endAddRecord({ state: "succeeded", created: ["p-first"] })
      await tick()
      await tick()
      expect(mod.getSnapshot().projectAddMade).toEqual({ add: 2, id: "p-new" })
    })
  })
})
