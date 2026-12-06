import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

// Loaded once at collection, where no test timeout applies and, with no window
// stubbed yet, the store boots nothing. Its first load is by far the slowest
// step in the file; left to the first test, a busy machine pushes that test
// past its timeout. Every test still imports its own fresh instance after
// `vi.resetModules`.
import "./store"

// Mock sonner before importing the store so the raiser the store calls
// (`lib/notify.ts`) picks up our spies (mirrors storeStatusToasts.test.ts). A
// REST 4xx/5xx rides no `/ws` CommandResult, so the store's own `.catch` must
// surface it as an error notification.
vi.mock("sonner", () => {
  const toast = Object.assign(vi.fn(), {
    success: vi.fn(),
    info: vi.fn(),
    error: vi.fn(),
    warning: vi.fn(),
    loading: vi.fn(),
    dismiss: vi.fn(),
    getToasts: vi.fn(() => []),
  })
  return { toast }
})

import { toast } from "sonner"
import { FakeWebSocket } from "@/test/fakeWebSocket"

// The confirmations the browser raises itself, read as their plain spelling.
// The real raisers still run, so the sonner spies above see every toast.
const raised: { tone: string; text: string }[] = []
// Warnings, errors and dismissals, with the id each names.
const alerts: { tone: string; text: string; id: string | undefined }[] = []
vi.mock("./notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./notify")>()
  const spy =
    (tone: string, raise: typeof actual.notifyInfo) =>
    (...args: Parameters<typeof actual.notifyInfo>) => {
      raised.push({ tone, text: actual.noticeText(args[0]) })
      raise(...args)
    }
  const alert =
    (tone: string, raise: typeof actual.notifyInfo) =>
    (...args: Parameters<typeof actual.notifyInfo>) => {
      alerts.push({ tone, text: actual.noticeText(args[0]), id: args[1]?.id })
      raise(...args)
    }
  return {
    ...actual,
    notifyInfo: spy("info", actual.notifyInfo),
    notifySuccess: spy("success", actual.notifySuccess),
    notifyWarning: alert("warning", actual.notifyWarning),
    notifyError: alert("error", actual.notifyError),
    dismissNotification: (id: string) => {
      alerts.push({ tone: "dismissed", text: "", id })
      actual.dismissNotification(id)
    },
  }
})

// The window `lib/notify.ts` gives an error: four times the 6s default the
// bootstrap document carries here. Asserting it (rather than the message alone)
// is what pins these call sites to dux's policy instead of sonner's own bare
// 4000ms default.
const ERROR_DURATION = 24000

// Whether the next ACTION endpoint (anything other than the boot reads) should
// fail. Toggled per test before invoking a store action.
let actionFails = false
// The HTTP status an action returns when `actionFails` is set. Defaults to 400;
// the create-conflict test bumps it to 409 to exercise the double-toast guard.
let actionStatus = 400
// The reason a failing action names in `x-dux-reason`, with an envelope body
// whose sentence is "the server said no"; null answers in plain text.
let actionReason: string | null = null
const actionCalls: Array<{ url: string; method?: string; body: unknown }> = []
// Extra fields merged into the bootstrap document (per-test overrides).
let bootstrapExtra: Record<string, unknown> = {}

function isBootRead(u: string): boolean {
  return (
    u.includes("/api/v1/workspace") ||
    u.includes("/api/v1/bootstrap") ||
    u.includes("/changes")
  )
}

const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
  // The public status route answers as every dux does: no password here.
  if (String(url).includes("/api/v1/auth/status")) {
    return new Response(
      JSON.stringify({ password_set: false, required_here: false, signed_in: false }),
      { status: 200, headers: { "content-type": "application/json" } },
    )
  }
  const u = String(url)
  if (isBootRead(u)) {
    if (u.includes("/api/v1/workspace")) {
      return {
        ok: true,
        status: 200,
        json: async () => ({
          projects: [{ id: "p1", name: "web" }],
          sessions: [],
          sidebar: { groups: [], agentless_start: null },
        }),
        text: async () => "",
        headers: { get: () => null },
      } as unknown as Response
    }
    if (u.includes("/api/v1/bootstrap")) {
      // Provide a configured provider list so the store's up-front provider
      // validation (which guards against a partial multi-field PATCH) lets a
      // `codex`/`claude` change through.
      return {
        ok: true,
        status: 200,
        json: async () => ({
          available_providers: ["codex", "claude"],
          ...bootstrapExtra,
        }),
        text: async () => "",
        headers: { get: () => null },
      } as unknown as Response
    }
    return {
      ok: true,
      status: 200,
      json: async () => ({}),
      text: async () => "",
      headers: { get: () => null },
    } as unknown as Response
  }
  actionCalls.push({
    url: u,
    method: init?.method,
    body: init?.body ? JSON.parse(init.body as string) : undefined,
  })
  if (actionThrows) throw new TypeError("Failed to fetch")
  if (actionFails) {
    const reason = actionReason
    const subject = actionSubject
    return {
      ok: false,
      status: actionStatus,
      text: async () =>
        reason === null
          ? "the server said no"
          : JSON.stringify({ error: reason, message: "the server said no", ...actionData }),
      headers: {
        get: (name: string) =>
          name === "x-dux-reason" ? reason : name === "x-dux-subject" ? subject : null,
      },
    } as unknown as Response
  }
  return {
    ok: true,
    status: actionOkStatus,
    json: async () => ({}),
    text: async () => "",
    headers: { get: () => null },
  } as unknown as Response
})

// The subject a failing action names in `x-dux-subject`, and the status a
// successful one answers with.
let actionSubject: string | null = null
let actionOkStatus = 200
// Route data a failing action's envelope carries beside its sentence.
let actionData: Record<string, unknown> = {}
// Every action's request fails without a reply, as a lost network does.
let actionThrows = false

beforeEach(() => {
  vi.clearAllMocks()
  actionFails = false
  actionStatus = 400
  actionReason = null
  actionSubject = null
  actionOkStatus = 200
  actionData = {}
  actionThrows = false
  actionCalls.length = 0
  bootstrapExtra = {}
  raised.length = 0
  alerts.length = 0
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

type Store = typeof import("./store")

async function loadStore() {
  const mod = await import("./store")
  await vi.waitFor(() => {
    expect(mod.getSnapshot().spine).not.toBeNull()
    // Wait for the bootstrap document too: the store's up-front provider
    // validation reads `available_providers` from it.
    expect(mod.getSnapshot().bootstrap).not.toBeNull()
  })
  // Drop the boot reads so per-test assertions only see action fetches.
  actionCalls.length = 0
  return mod
}

describe("store write actions route to REST", () => {
  it("createAgent POSTs the new-session endpoint", async () => {
    const mod = await loadStore()
    mod.createAgent("p1", "feat")
    await vi.waitFor(() => expect(actionCalls.length).toBe(1))
    expect(actionCalls[0].url).toBe("/api/v1/sessions")
    expect(actionCalls[0].method).toBe("POST")
    expect(actionCalls[0].body).toEqual({ kind: "new", project_id: "p1", name: "feat" })
  })

  it("deleteSession DELETEs with the delete_worktree flag", async () => {
    const mod = await loadStore()
    mod.deleteSession("s1", true)
    await vi.waitFor(() => expect(actionCalls.length).toBe(1))
    expect(actionCalls[0].url).toBe("/api/v1/sessions/s1?delete_worktree=true")
    expect(actionCalls[0].method).toBe("DELETE")
  })

  it("deleteProject DELETEs the cascade endpoint with delete_worktrees=true", async () => {
    // The destructive cascade must route to the `?delete_worktrees=true`
    // variant (WireCommand::DeleteProject) so agents AND their worktrees are
    // removed; the plain keep-worktrees `removeProject` omits the flag.
    const mod = await loadStore()
    mod.deleteProject("p1")
    await vi.waitFor(() => expect(actionCalls.length).toBe(1))
    expect(actionCalls[0].url).toBe("/api/v1/projects/p1?delete_worktrees=true")
    expect(actionCalls[0].method).toBe("DELETE")
  })

  it("toggleSessionAutoReopen PATCHes auto_reopen", async () => {
    const mod = await loadStore()
    mod.toggleSessionAutoReopen("s1", false)
    await vi.waitFor(() => expect(actionCalls.length).toBe(1))
    expect(actionCalls[0].url).toBe("/api/v1/sessions/s1")
    expect(actionCalls[0].method).toBe("PATCH")
    expect(actionCalls[0].body).toEqual({ auto_reopen: false })
  })

  it("updateProjectSettings PATCHes the project (and no-ops on an empty patch)", async () => {
    const mod = await loadStore()
    mod.updateProjectSettings("p1", {})
    expect(actionCalls.length).toBe(0)
    mod.updateProjectSettings("p1", { provider: "codex" })
    await vi.waitFor(() => expect(actionCalls.length).toBe(1))
    expect(actionCalls[0].url).toBe("/api/v1/projects/p1")
    expect(actionCalls[0].method).toBe("PATCH")
    expect(actionCalls[0].body).toEqual({ provider: "codex" })
  })

  it("updateProjectSettings says what it saved, and that an empty patch saved nothing", async () => {
    const mod = await loadStore()
    expect(await mod.updateProjectSettings("p1", {}, "environment")).toBe(true)
    expect(raised).toEqual([
      { tone: "info", text: "Nothing to save: the environment for project web is unchanged." },
    ])
    raised.length = 0

    expect(await mod.updateProjectSettings("p1", {})).toBe(true)
    expect(raised).toEqual([
      { tone: "info", text: "Nothing to save: the settings for project web are unchanged." },
    ])
    raised.length = 0

    expect(
      await mod.updateProjectSettings("p1", { provider: null, startup_command: "make", env: {} }),
    ).toBe(true)
    expect(raised).toEqual([
      {
        tone: "success",
        text: "Saved the default provider, startup command and environment for project web.",
      },
    ])
  })

  it("updateProjectSettings reports a refusal and never claims it saved", async () => {
    const mod = await loadStore()
    actionFails = true
    expect(await mod.updateProjectSettings("p1", { startup_command: "make" })).toBe(false)
    expect(toast.error).toHaveBeenCalledWith("the server said no", expect.anything())
    expect(raised).toEqual([])
  })

  it("updateProjectSettings keeps a half-saved field on screen until dismissed", async () => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = 500
    expect(await mod.updateProjectSettings("p1", { startup_command: "make" })).toBe(false)
    expect(toast.error).toHaveBeenCalledWith(
      "the server said no",
      expect.objectContaining({ duration: Infinity }),
    )
    vi.mocked(toast.error).mockClear()

    actionStatus = 400
    expect(await mod.updateProjectSettings("p1", { startup_command: "make" })).toBe(false)
    expect(toast.error).toHaveBeenCalledWith(
      "the server said no",
      expect.objectContaining({ duration: ERROR_DURATION }),
    )
  })

  it("submitAttachPullRequest POSTs the typed reference and goes back to the Pull requests dialog", async () => {
    const mod = await loadStore()
    mod.openPullRequests("s1")
    mod.openAttachPullRequest("s1")
    expect(mod.getSnapshot().pullRequestsTarget).toBeNull()
    mod.setAttachPullRequestDraft("  #123  ")
    mod.submitAttachPullRequest()
    await vi.waitFor(() => expect(actionCalls.length).toBe(1))
    expect(actionCalls[0].url).toBe("/api/v1/sessions/s1/pull-requests")
    expect(actionCalls[0].method).toBe("POST")
    expect(actionCalls[0].body).toEqual({ pr: "#123" })
    // Deferred action: the dialog closes on submit, the outcome rides the
    // status toast stream.
    expect(mod.getSnapshot().attachPullRequestTarget).toBeNull()
    expect(mod.getSnapshot().pullRequestsTarget).toBe("s1")
  })

  it("closeAttachPullRequest goes back to the Pull requests dialog it was opened from", async () => {
    const mod = await loadStore()
    mod.openPullRequests("s1")
    mod.openAttachPullRequest("s1")
    mod.closeAttachPullRequest()
    expect(mod.getSnapshot().attachPullRequestTarget).toBeNull()
    expect(mod.getSnapshot().pullRequestsTarget).toBe("s1")
  })

  it("submitAttachPullRequest refuses an empty draft without a request", async () => {
    const mod = await loadStore()
    mod.openAttachPullRequest("s1")
    mod.setAttachPullRequestDraft("   ")
    mod.submitAttachPullRequest()
    expect(actionCalls.length).toBe(0)
    expect(mod.getSnapshot().attachPullRequestTarget).toBe("s1")
  })

  const key = { host: "github.com", owner_repo: "o/r", number: 12 }
  it.each([
    ["detachPullRequest", (m: Store) => m.detachPullRequest("s1", key), "POST", "/detach", key],
    ["hidePullRequest", (m: Store) => m.hidePullRequest("s1", key), "POST", "/hide", key],
    ["showPullRequest", (m: Store) => m.showPullRequest("s1", key), "POST", "/show", key],
    [
      "setPullRequestSort",
      (m: Store) => m.setPullRequestSort("s1", "manual"),
      "PUT",
      "/sort",
      { mode: "manual" },
    ],
    [
      "movePullRequest",
      (m: Store) => m.movePullRequest("s1", key, "top"),
      "POST",
      "/move",
      { pr: key, to: "top" },
    ],
    [
      "reorderPullRequests",
      (m: Store) => m.reorderPullRequests("s1", [key]),
      "PUT",
      "/order",
      { order: [key] },
    ],
  ] as const)("%s sends the change the server's pull-request route reads", async (_, act, method, path, body) => {
    const mod = await loadStore()
    act(mod)
    await vi.waitFor(() => expect(actionCalls.length).toBe(1))
    expect(actionCalls[0].url).toBe(`/api/v1/sessions/s1/pull-requests${path}`)
    expect(actionCalls[0].method).toBe(method)
    expect(actionCalls[0].body).toEqual(body)
  })

  it("pullProject POSTs the new project pull endpoint", async () => {
    const mod = await loadStore()
    mod.pullProject("p1")
    await vi.waitFor(() => expect(actionCalls.length).toBe(1))
    expect(actionCalls[0].url).toBe("/api/v1/projects/p1/pull")
  })

  it("openCreateAgent seeds the copy checkbox true when the bootstrap omits the field", async () => {
    const mod = await loadStore()
    mod.openCreateAgent("p1")
    expect(mod.getSnapshot().createAgentCopyChanges).toBe(true)
  })

  it("openCreateAgent seeds the copy checkbox from the bootstrap default", async () => {
    bootstrapExtra = { copy_uncommitted_changes_by_default: false }
    const mod = await loadStore()
    mod.openCreateAgent("p1")
    expect(mod.getSnapshot().createAgentCopyChanges).toBe(false)
  })

  it("openCreateAgent pre-checks the randomize box when the config default is on", async () => {
    bootstrapExtra = { randomize_agent_names_by_default: true }
    const mod = await loadStore()
    mod.openCreateAgent("p1")
    const snap = mod.getSnapshot()
    expect(snap.createAgentTarget).toEqual({ kind: "new", projectId: "p1" })
    expect(snap.createAgentRandomize).toBe(true)
  })

  it("openCreateAgent leaves the randomize box unchecked when the config default is off", async () => {
    bootstrapExtra = { randomize_agent_names_by_default: false }
    const mod = await loadStore()
    mod.openCreateAgent("p1")
    const snap = mod.getSnapshot()
    expect(snap.createAgentTarget).toEqual({ kind: "new", projectId: "p1" })
    expect(snap.createAgentRandomize).toBe(false)
  })

  it("submitNameDialog carries the copy checkbox in the create body", async () => {
    const mod = await loadStore()
    mod.openCreateAgent("p1")
    mod.toggleCreateAgentCopyChanges()
    expect(mod.getSnapshot().createAgentCopyChanges).toBe(false)
    mod.submitNameDialog("feat")
    await vi.waitFor(() => expect(actionCalls.length).toBe(1))
    // Followed as an operation, so the form hears at once whether it started.
    expect(actionCalls[0].url).toBe("/api/v1/sessions?operation=1")
    expect(actionCalls[0].body).toEqual({
      kind: "new",
      project_id: "p1",
      name: "feat",
      copy_uncommitted_changes: false,
    })
  })
})

describe("store write actions surface REST errors as a toast", () => {
  it("createAgent shows an error toast on a non-2xx", async () => {
    const mod = await loadStore()
    actionFails = true
    mod.createAgent("p1", "feat")
    await vi.waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith("the server said no", {
        duration: ERROR_DURATION,
        description: expect.anything(),
      }),
    )
  })

  it("submitAttachPullRequest shows an error toast on a non-2xx", async () => {
    const mod = await loadStore()
    actionFails = true
    mod.openAttachPullRequest("s1")
    mod.setAttachPullRequestDraft("#123")
    mod.submitAttachPullRequest()
    await vi.waitFor(() => expect(toast.error).toHaveBeenCalled())
    expect(vi.mocked(toast.error).mock.calls[0][0]).toContain(
      "the server said no",
    )
  })

  it("detachPullRequest shows an error toast on a non-2xx", async () => {
    const mod = await loadStore()
    actionFails = true
    mod.detachPullRequest("s1", { host: "github.com", owner_repo: "o/r", number: 12 })
    await vi.waitFor(() => expect(toast.error).toHaveBeenCalled())
    expect(vi.mocked(toast.error).mock.calls[0][0]).toContain(
      "the server said no",
    )
  })

  it("deleteSession shows an error toast on a non-2xx", async () => {
    const mod = await loadStore()
    actionFails = true
    mod.deleteSession("s1", false)
    await vi.waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith("the server said no", {
        duration: ERROR_DURATION,
        description: expect.anything(),
      }),
    )
  })

  it("deleteSession does NOT toast a 409 (refusal already surfaced via /ws)", async () => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = 409
    mod.deleteSession("s1", true)
    // Let the DELETE fire and its rejection chain (the .catch) fully settle.
    await vi.waitFor(() => expect(actionCalls.length).toBe(1))
    await new Promise((resolve) => setTimeout(resolve, 0))
    // A delete refused because a tab is still launching is broadcast over /ws;
    // the REST .catch must stay silent so the user sees exactly one toast.
    expect(toast.error).not.toHaveBeenCalled()
  })

  it("createAgent does NOT toast a 409 (already surfaced via the /ws status stream)", async () => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = 409
    mod.createAgent("p1", "feat")
    // Wait until the create POST has fired and let its rejection chain fully
    // settle (a macrotask flush drains the request's await chain + the .catch).
    await vi.waitFor(() => expect(actionCalls.length).toBe(1))
    await new Promise((resolve) => setTimeout(resolve, 0))
    // The in-flight guard's 409 is broadcast over /ws (scoped to this client); the
    // REST .catch must stay silent so the user sees exactly one toast, not two.
    expect(toast.error).not.toHaveBeenCalled()
  })

  it("createAgent does NOT toast a 422 (the failed create's own final rides /ws)", async () => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = 422
    mod.createAgent("p1", "feat")
    await vi.waitFor(() => expect(actionCalls.length).toBe(1))
    await new Promise((resolve) => setTimeout(resolve, 0))
    // The 422 body IS the operation's error final, and that final also reaches
    // this connection over /ws, so the REST .catch stays silent.
    expect(toast.error).not.toHaveBeenCalled()
  })

  it("createAgent toasts once a 422 the server refused before it started, which no status reports", async () => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = 422
    actionReason = "refused"
    mod.createAgent("p1", "feat")
    await vi.waitFor(() => expect(actionCalls.length).toBe(1))
    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(toast.error).toHaveBeenCalledTimes(1)
    expect(toast.error).toHaveBeenCalledWith("the server said no", {
      duration: ERROR_DURATION,
      description: expect.anything(),
    })
  })

  it("replaces the warning of a create it stopped waiting for with the refusal that came after", async () => {
    bootstrapExtra = { new_agent_request_timeout_seconds: 5 }
    const mod = await loadStore()
    let answer: ((resp: Response) => void) | null = null
    fetchMock.mockImplementationOnce(
      () =>
        new Promise<Response>((resolve) => {
          answer = resolve
        }),
    )
    vi.useFakeTimers({ shouldAdvanceTime: true })
    try {
      mod.openCreateAgent("p1")
      mod.submitNameDialog("feat")
      await vi.waitFor(() => expect(answer).not.toBeNull())
      vi.advanceTimersByTime(5_000)
      expect(alerts.map((a) => a.tone)).toEqual(["warning"])
      const warningId = alerts[0].id

      answer!(
        new Response(JSON.stringify({ error: "refused", message: "the server said no" }), {
          status: 422,
          headers: { "content-type": "application/json", "x-dux-reason": "refused" },
        }),
      )

      await vi.waitFor(() => expect(alerts).toHaveLength(2))
      expect(alerts[1]).toEqual({
        tone: "error",
        text: "The agent feat was not created. the server said no",
        id: warningId,
      })
    } finally {
      vi.useRealTimers()
    }
  })

  it("createAgent still toasts a non-409 REST error", async () => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = 400
    mod.createAgent("p1", "feat")
    await vi.waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith("the server said no", {
        duration: ERROR_DURATION,
        description: expect.anything(),
      }),
    )
  })

  it("clears the connection id when the socket drops", async () => {
    const mod = await loadStore()
    // Read connection from the SAME (post-resetModules) module graph the store
    // imported, so we observe the id the store's handlers actually mutate.
    const conn = await import("./connection")
    mod.eventsSocket.onEvent({ event: "connected", id: "conn-9" })
    expect(conn.getConnectionId()).toBe("conn-9")
    mod.eventsSocket.onConn("closed")
    // The dead id must not linger; subsequent REST actions fall back to scope All.
    expect(conn.getConnectionId()).toBeNull()
  })
})

describe("a button's change answers the button once dux answered", () => {
  it("showPullRequest settles after dux's refusal is raised as a notice", async () => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = 422
    actionReason = "refused"
    await mod.showPullRequest("s1", { host: "github.com", owner_repo: "o/r", number: 12 })
    expect(alerts).toContainEqual({ tone: "error", text: "the server said no", id: undefined })
  })
})

// What a confirm dialog's change answers the dialog: it went (done, or taken to
// run on), its target is gone, or dux's own sentence for every other answer,
// which is also raised as a notice for a person who has left the dialog.
describe("a confirmed change answers the dialog that asked for it", () => {
  const guarded = [
    ["killSessionPty", (m: Store) => m.killSessionPty("s1", true)],
    ["stopTab", (m: Store) => m.stopTab("s1", "t1")],
    ["closeTab", (m: Store) => m.closeTab("s1", "t1")],
    ["deleteTerminalRow", (m: Store) => m.deleteTerminalRow("trow-1")],
    ["reconnectSession", (m: Store) => m.reconnectSession("s1", true)],
  ] as const

  it.each(guarded)("%s went when dux did it", async (_, act) => {
    const mod = await loadStore()
    expect(await act(mod)).toEqual({ kind: "went" })
  })

  it.each(guarded)("%s went when dux took it to run on", async (_, act) => {
    const mod = await loadStore()
    actionOkStatus = 202
    expect(await act(mod)).toEqual({ kind: "went" })
  })

  it.each(
    guarded.flatMap(([name, act]) =>
      (
        [
          ["refused", 422, "refused"],
          ["driven", 423, "driven"],
          ["in the way", 409, "in-the-way"],
          ["failed", 500, "failed"],
          ["not answered", 503, "no-answer"],
        ] as const
      ).map(([kind, status, reason]) => [name, kind, act, status, reason] as const),
    ),
  )("%s keeps dux's sentence when %s, and raises it as a notice", async (_, __, act, status, reason) => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = status
    actionReason = reason
    expect(await act(mod)).toEqual({ kind: "refused", message: "the server said no" })
    expect(alerts).toContainEqual({ tone: "error", text: "the server said no", id: undefined })
  })

  it.each(guarded)("%s keeps a sentence when no reply came", async (_, act) => {
    const mod = await loadStore()
    actionThrows = true
    expect(await act(mod)).toEqual({ kind: "refused", message: "Could not reach the server." })
  })

  const projectChanges = [
    ["changeBaseBranch", (m: Store) => m.changeBaseBranch("p1", "release")],
    ["checkoutDefaultBranch", (m: Store) => m.checkoutDefaultBranch("p1")],
  ] as const

  it.each(projectChanges)("%s went when dux took it to run on", async (_, act) => {
    const mod = await loadStore()
    actionOkStatus = 202
    expect(await act(mod)).toEqual({ kind: "went" })
  })

  it.each(projectChanges)("%s keeps dux's sentence when refused", async (_, act) => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = 422
    actionReason = "refused"
    expect(await act(mod)).toEqual({ kind: "refused", message: "the server said no" })
    expect(alerts).toContainEqual({ tone: "error", text: "the server said no", id: undefined })
  })

  it.each(projectChanges)("%s says the project is gone when dux no longer knows it", async (_, act) => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = 404
    actionReason = "unknown"
    actionSubject = "project"
    expect(await act(mod)).toEqual({ kind: "gone" })
  })

  // The New agent form under the prompt goes only with a create dux took.
  it("confirmCreateWithExistingBranch closes the New agent form once the create went, and keeps it on a refusal", async () => {
    const mod = await loadStore()
    mod.openCreateAgent("p1")
    actionFails = true
    actionStatus = 409
    actionReason = "existing-branch"
    actionData = { existing_branch: { name: "feat", location: "local" } }
    mod.createAgent("p1", "feat")
    await vi.waitFor(() => expect(mod.getSnapshot().existingBranchTarget).not.toBeNull())

    actionStatus = 422
    actionReason = "refused"
    actionData = {}
    expect(await mod.confirmCreateWithExistingBranch()).toEqual({
      kind: "refused",
      message: "the server said no",
    })
    expect(mod.getSnapshot().createAgentTarget).toEqual({ kind: "new", projectId: "p1" })
    expect(actionCalls.at(-1)?.body).toMatchObject({ use_existing_branch: true })

    actionFails = false
    actionOkStatus = 202
    expect(await mod.confirmCreateWithExistingBranch()).toEqual({ kind: "went" })
    expect(mod.getSnapshot().createAgentTarget).toBeNull()
  })

  it.each([
    ["killSessionPty", (m: Store) => m.killSessionPty("s1", true)],
    ["reconnectSession", (m: Store) => m.reconnectSession("s1", true)],
  ] as const)("%s says the agent is gone when dux no longer knows it", async (_, act) => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = 404
    actionReason = "unknown"
    actionSubject = "session"
    expect(await act(mod)).toEqual({ kind: "gone" })
  })
})
