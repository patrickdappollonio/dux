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
import { type Prose, proseText } from "./prose"
import { FakeWebSocket } from "@/test/fakeWebSocket"
import { stubRoutedFetch } from "@/test/routedFetch"

// The confirmations the browser raises itself, read as their plain spelling,
// with the id one names when it takes another's place. The real raisers still
// run, so the sonner spies above see every toast.
const raised: { tone: string; text: string; id?: string }[] = []
// Warnings, errors and dismissals, with the id each names.
const alerts: { tone: string; text: string; id: string | undefined }[] = []
vi.mock("./notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./notify")>()
  const spy =
    (tone: string, raise: typeof actual.notifyInfo) =>
    (...args: Parameters<typeof actual.notifyInfo>) => {
      raised.push({ tone, text: actual.noticeText(args[0]), id: args[1]?.id })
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

// The warning the new-agent outlook read answers for the create dialog's copy box.
let outlookWarning: Prose | null = null
// How many files the outlook read says the project checkout has uncommitted.
let outlookUncommittedFiles: number | null = null

function isBootRead(u: string): boolean {
  return (
    u.includes("/api/v1/workspace") ||
    u.includes("/api/v1/bootstrap") ||
    u.includes("/changes") ||
    u.includes("/new-agent-outlook")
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
          terminals: workspaceTerminals,
          sidebar: { groups: [], agentless_start: null },
        }),
        text: async () => "",
        headers: { get: () => null },
      } as unknown as Response
    }
    if (u.includes("/new-agent-outlook")) {
      outlookCalls.push(u)
      return new Response(JSON.stringify({
          copy_changes_warning: outlookWarning,
          uncommitted_files: outlookUncommittedFiles,
        }), {
        status: 200,
        headers: { "content-type": "application/json" },
      })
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
  if (u.includes("/api/v1/operations/")) {
    operationCalls.push(u)
    return new Promise<Response>(() => {})
  }
  actionCalls.push({
    url: u,
    method: init?.method,
    body: init?.body ? JSON.parse(init.body as string) : undefined,
  })
  if (actionThrows) throw new TypeError("Failed to fetch")
  await beforeAnswer?.()
  if (actionAnswer !== null) return actionAnswer()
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
          name === "x-dux-reason"
            ? reason
            : name === "x-dux-subject"
              ? subject
              : name === "x-dux-done"
                ? actionDone
                : null,
      },
    } as unknown as Response
  }
  return {
    ok: true,
    status: actionOkStatus,
    json: async () => actionOkBody,
    text: async () => JSON.stringify(actionOkBody),
    headers: { get: () => null },
  } as unknown as Response
})

// The subject a failing action names in `x-dux-subject`, and the status a
// successful one answers with.
let actionSubject: string | null = null
// What a failing action names in `x-dux-done` as made before it stopped.
let actionDone: string | null = null
let actionOkStatus = 200
// The body a successful action answers with.
let actionOkBody: unknown = {}
// Route data a failing action's envelope carries beside its sentence.
let actionData: Record<string, unknown> = {}
// Every action's request fails without a reply, as a lost network does.
let actionThrows = false
// The terminals the workspace document lists.
let workspaceTerminals: unknown[] = []
// Runs after an action is sent and before dux answers it.
let beforeAnswer: (() => Promise<void> | void) | null = null
// The whole reply every action gets, in place of the ones above.
let actionAnswer: (() => Response) | null = null
// Every follow of an operation record, which is never answered.
const operationCalls: string[] = []
// Every read of a project's new-agent outlook.
const outlookCalls: string[] = []

// A record of a change dux took, as its 202 holds it and a follow reads it.
function record(state: string, extra: Record<string, unknown> = {}) {
  return { id: "op-1", kind: "agent.create", state, message: "", created: [], removed: [], parts: [], ...extra }
}

function json(body: unknown, status = 200, headers: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json", ...headers },
  })
}

// dux's 202 for a change it took, with its record.
function acceptedWith(body: ReturnType<typeof record>, headers: Record<string, string> = {}): Response {
  return json(body, 202, {
    location: `/api/v1/operations/${body.id}`,
    "x-dux-operation": body.id,
    ...headers,
  })
}

// dux's 202 for a change it took and keeps no record of, with its sentence.
const UNRECORDED = "dux took the change, but cannot say how it ends."
function withoutRecord(): Response {
  return json({ message: UNRECORDED }, 202, { "x-dux-accepted": "without-record" })
}

beforeEach(() => {
  vi.clearAllMocks()
  workspaceTerminals = []
  beforeAnswer = null
  actionAnswer = null
  operationCalls.length = 0
  outlookCalls.length = 0
  outlookWarning = null
  outlookUncommittedFiles = null
  actionFails = false
  actionStatus = 400
  actionReason = null
  actionSubject = null
  actionDone = null
  actionOkStatus = 200
  actionOkBody = {}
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

  // dux's status tells how a removal it took ends, so the app says nothing.
  it.each([
    ["deleteSession", (m: Store) => m.deleteSession("s1", true), "session.delete"],
    ["removeProject", (m: Store) => m.removeProject("p1"), "project.remove"],
    ["deleteProject", (m: Store) => m.deleteProject("p1"), "project.remove"],
  ] as const)("%s reads dux's 202 with a record as taken, as a 204, whatever the record says", async (_, act, kind) => {
    const mod = await loadStore()
    for (const state of ["running", "failed", "succeeded"]) {
      actionAnswer = () =>
        acceptedWith(record(state, { kind, message: state === "failed" ? "The worktree is busy." : "" }))
      expect(await act(mod)).toBeNull()
    }
    actionAnswer = () => new Response(null, { status: 204 })
    expect(await act(mod)).toBeNull()
    expect(alerts).toEqual([])
    expect(raised).toEqual([])
    expect(operationCalls).toEqual([])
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
    expect(await mod.updateProjectSettings("p1", {}, "environment")).toEqual({ kind: "unchanged" })
    expect(raised).toEqual([
      { tone: "info", text: "Nothing to save: the environment for project web is unchanged." },
    ])
    raised.length = 0

    expect(await mod.updateProjectSettings("p1", {})).toEqual({ kind: "unchanged" })
    expect(raised).toEqual([
      { tone: "info", text: "Nothing to save: the settings for project web are unchanged." },
    ])
    raised.length = 0

    expect(
      await mod.updateProjectSettings("p1", { provider: null, startup_command: "make", env: {} }),
    ).toEqual({ kind: "saved" })
    expect(raised).toEqual([
      {
        tone: "success",
        text: "Saved the default provider, startup command and environment for project web.",
      },
    ])
  })

  // A save whose config.toml write dux is still running is taken, with the
  // record that ends with the write: dux's own keyed status tells how it ends.
  const stillWriting =
    (message: string, headers: Record<string, string> = {}) =>
    () =>
      acceptedWith(record("running", { id: "op-7", kind: "config.write", message }), {
        "x-dux-field": "startup_command",
        ...headers,
      })

  it("updateProjectSettings never calls saved a change dux is still writing, and lets its dialog close", async () => {
    const mod = await loadStore()
    actionAnswer = stillWriting("")
    expect(await mod.updateProjectSettings("p1", { startup_command: "make" })).toEqual({
      kind: "still-writing",
    })
    expect(actionCalls[0].method).toBe("PATCH")
    expect(raised).toEqual([])
    expect(alerts).toEqual([])
  })

  it("updateProjectSettings hands the dialog dux's sentence and the fields left when dux stopped at a field it is still writing", async () => {
    const mod = await loadStore()
    actionAnswer = stillWriting(
      "dux is still writing the startup command for project web to config.toml; the environment was not attempted.",
      { "x-dux-not-tried": "env" },
    )
    const result = await mod.updateProjectSettings("p1", {
      startup_command: "make",
      env: { A: "1" },
    })
    if (result.kind !== "stopped") throw new Error(`expected a stop, got ${result.kind}`)
    expect(result.tone).toBe("warning")
    expect(typeof result.said === "string" ? result.said : proseText(result.said)).toBe(
      "dux is still writing the startup command for project web to config.toml; the environment was not attempted.",
    )
    expect(result.field).toBe("startup_command")
    expect(result.done).toEqual([])
    expect(result.notTried).toEqual(["env"])
    expect(result.sticky).toBe(false)
    // The form is the one place it is said.
    expect(raised).toEqual([])
    expect(alerts).toEqual([])
  })

  it("updateProjectSettings keeps the dialog open with dux's sentence for a 202 record that already failed", async () => {
    const mod = await loadStore()
    actionAnswer = () => acceptedWith(record("failed", { id: "op-5", kind: "config.write", message: "The startup command could not be written." }))
    const result = await mod.updateProjectSettings("p1", { startup_command: "make" })
    if (result.kind !== "stopped") throw new Error(`expected a stop, got ${result.kind}`)
    expect(result.tone).toBe("error")
    expect(String(result.said)).toBe("The startup command could not be written.")
    expect(result.sticky).toBe(true)
    // The dialog holds the sentence, and dux's status for the same record is
    // dismissed rather than shown a second time.
    expect(raised).toEqual([])
    expect(toast.error).not.toHaveBeenCalled()
    expect(alerts).toEqual([{ tone: "dismissed", text: "", id: "op-5" }])
  })

  it("updateProjectSettings reads a 202 record that ended partly as a stop with its headers", async () => {
    const mod = await loadStore()
    actionAnswer = () =>
      acceptedWith(
        record("partial", { id: "op-6", kind: "config.write", message: "Only the startup command was saved." }),
        { "x-dux-field": "env", "x-dux-done": "startup_command" },
      )
    const result = await mod.updateProjectSettings("p1", {
      startup_command: "make",
      env: { A: "1" },
    })
    if (result.kind !== "stopped") throw new Error(`expected a stop, got ${result.kind}`)
    expect(result.tone).toBe("warning")
    expect(String(result.said)).toBe("Only the startup command was saved.")
    expect(result.field).toBe("env")
    expect(result.done).toEqual(["startup_command"])
    expect(result.notTried).toEqual([])
    expect(result.sticky).toBe(true)
    expect(raised).toEqual([])
    expect(alerts).toEqual([{ tone: "dismissed", text: "", id: "op-6" }])
    mod.eventsSocket.onEvent({
      event: "status",
      key: "op-6",
      tone: "warning",
      message: "Only the startup command was saved.",
    })
    expect(toast.warning).not.toHaveBeenCalled()
    expect(toast.error).not.toHaveBeenCalled()
  })

  it("updateProjectSettings counts the field a 202 record already wrote as saved and suppresses its status", async () => {
    const mod = await loadStore()
    actionAnswer = () =>
      acceptedWith(
        record("succeeded", { id: "op-8", kind: "config.write", message: "Saved the startup command." }),
        { "x-dux-field": "startup_command", "x-dux-not-tried": "env" },
      )
    const result = await mod.updateProjectSettings("p1", {
      startup_command: "make",
      env: { A: "1" },
    })
    if (result.kind !== "stopped") throw new Error(`expected a stop, got ${result.kind}`)
    expect(result.tone).toBe("warning")
    expect(String(result.said)).toBe("Saved the startup command.")
    expect(result.field).toBe("startup_command")
    expect(result.done).toEqual(["startup_command"])
    expect(result.notTried).toEqual(["env"])
    expect(result.sticky).toBe(true)
    expect(raised).toEqual([])
    expect(alerts).toEqual([{ tone: "dismissed", text: "", id: "op-8" }])
  })

  it("updateProjectSettings tells dux's sentence once for a 202 without a record", async () => {
    const mod = await loadStore()
    actionAnswer = withoutRecord
    expect(await mod.updateProjectSettings("p1", { startup_command: "make" })).toEqual({
      kind: "still-writing",
    })
    expect(raised).toEqual([{ tone: "info", text: UNRECORDED }])
    expect(alerts).toEqual([])
  })

  it("updateProjectSettings shows dux's sentence, never raw JSON, for a 202 without a record that skipped parts", async () => {
    const mod = await loadStore()
    actionAnswer = () =>
      json(
        { message: UNRECORDED },
        202,
        {
          "x-dux-accepted": "without-record",
          "x-dux-field": "startup_command",
          "x-dux-not-tried": "env",
        },
      )
    const result = await mod.updateProjectSettings("p1", {
      startup_command: "make",
      env: { A: "1" },
    })
    if (result.kind !== "stopped") throw new Error(`expected a stop, got ${result.kind}`)
    expect(result.tone).toBe("warning")
    expect(result.said).toBe(UNRECORDED)
    expect(result.field).toBe("startup_command")
    expect(result.done).toEqual([])
    expect(result.notTried).toEqual(["env"])
    expect(raised).toEqual([])
  })

  it("updateProjectSettings says in its own words what dux did not try when dux's record gives no sentence", async () => {
    const mod = await loadStore()
    actionAnswer = stillWriting("", { "x-dux-not-tried": "env" })
    const result = await mod.updateProjectSettings("p1", {
      startup_command: "make",
      env: { A: "1" },
    })
    if (result.kind !== "stopped") throw new Error(`expected a stop, got ${result.kind}`)
    expect(typeof result.said === "string" ? result.said : proseText(result.said)).toBe(
      "dux is still writing part of the settings for project web to config.toml, and did not try to save the rest. Look at them, then save again.",
    )
    expect(result.notTried).toEqual(["env"])
  })

  it("updateProjectSettings says a record that ended partly made only part of the save when it gives no sentence", async () => {
    const mod = await loadStore()
    actionAnswer = () =>
      acceptedWith(
        record("partial", { id: "op-9", kind: "config.write", message: "" }),
        { "x-dux-field": "env", "x-dux-done": "startup_command" },
      )
    const result = await mod.updateProjectSettings("p1", {
      startup_command: "make",
      env: { A: "1" },
    })
    if (result.kind !== "stopped") throw new Error(`expected a stop, got ${result.kind}`)
    expect(typeof result.said === "string" ? result.said : proseText(result.said)).toBe(
      "dux ended the save of the settings for project web with only part of it made, and did not try to save the rest. Look at them, then save again.",
    )
    expect(result.done).toEqual(["startup_command"])
    expect(result.notTried).toEqual([])
    expect(result.sticky).toBe(true)
  })

  it("updateProjectSettings hands an unreadable-request refusal (400 invalid) to its dialog and never claims it saved", async () => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = 400
    actionReason = "invalid"
    const result = await mod.updateProjectSettings("p1", { startup_command: "make" })
    if (result.kind !== "stopped") throw new Error(`expected a stop, got ${result.kind}`)
    expect(result.tone).toBe("error")
    expect(String(result.said)).toBe("the server said no")
    expect(result.sticky).toBe(false)
    expect(toast.error).not.toHaveBeenCalled()
    expect(raised).toEqual([])
  })

  it.each([
    ["invalid", 400, false],
    ["refused", 422, false],
    ["half-saved", 500, true],
    ["failed", 500, true],
  ] as const)(
    "updateProjectSettings keeps the dialog open with dux's sentence and stickiness for a %s refusal",
    async (reason, status, sticky) => {
      const mod = await loadStore()
      actionFails = true
      actionReason = reason
      actionStatus = status
      const result = await mod.updateProjectSettings("p1", { startup_command: "make" })
      if (result.kind !== "stopped") throw new Error(`expected a stop, got ${result.kind}`)
      expect(result.tone).toBe("error")
      expect(String(result.said)).toBe("the server said no")
      expect(result.sticky).toBe(sticky)
      expect(toast.error).not.toHaveBeenCalled()
    },
  )

  it("updateProjectSettings hands the dialog the field and the parts dux wrote before it stopped", async () => {
    const mod = await loadStore()
    actionFails = true
    actionReason = "failed"
    actionStatus = 500
    actionDone = "startup_command"
    const result = await mod.updateProjectSettings("p1", { startup_command: "make", env: { A: "1" } })
    if (result.kind !== "stopped") throw new Error(`expected a stop, got ${result.kind}`)
    expect(result.done).toEqual(["startup_command"])
  })

  it("attachPullRequest POSTs the reference, and leaves the dialog to close itself", async () => {
    const mod = await loadStore()
    mod.openPullRequests("s1")
    mod.openAttachPullRequest("s1")
    expect(mod.getSnapshot().pullRequestsTarget).toBeNull()
    actionAnswer = () => acceptedWith(record("running", { kind: "pull-request.attach" }))
    expect(await mod.attachPullRequest("s1", "#123")).toEqual({ kind: "went" })
    expect(actionCalls).toHaveLength(1)
    expect(actionCalls[0].url).toBe("/api/v1/sessions/s1/pull-requests")
    expect(actionCalls[0].method).toBe("POST")
    expect(actionCalls[0].body).toEqual({ pr: "#123" })
    expect(mod.getSnapshot().attachPullRequestTarget).toBe("s1")
  })

  it("closeAttachPullRequest goes back to the Pull requests dialog it was opened from", async () => {
    const mod = await loadStore()
    mod.openPullRequests("s1")
    mod.openAttachPullRequest("s1")
    mod.closeAttachPullRequest()
    expect(mod.getSnapshot().attachPullRequestTarget).toBeNull()
    expect(mod.getSnapshot().pullRequestsTarget).toBe("s1")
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
    ["refreshPullRequests", (m: Store) => m.refreshPullRequests("s1"), "POST", "/refresh", {}],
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

  it("openCreateAgent leaves the copy checkbox unticked when the bootstrap omits the field", async () => {
    const mod = await loadStore()
    mod.openCreateAgent("p1")
    expect(mod.getSnapshot().createAgentCopyChanges).toBe(false)
  })

  it("openCreateAgent reads the project's outlook and keeps its copy warning for the dialog", async () => {
    outlookWarning = ["The agent will start from the local ", { name: "main", quoted: true }, ", behind origin."]
    const mod = await loadStore()
    mod.openCreateAgent("p1")
    expect(mod.getSnapshot().createAgentCopyWarning).toBeNull()
    await vi.waitFor(() =>
      expect(mod.getSnapshot().createAgentCopyWarning).toEqual(outlookWarning),
    )
    expect(outlookCalls).toEqual(["/api/v1/projects/p1/new-agent-outlook"])
    mod.closeCreateAgent()
    expect(mod.getSnapshot().createAgentCopyWarning).toBeNull()
  })

  it("openCreateAgent keeps the checkout's uncommitted file count for the copy box", async () => {
    outlookUncommittedFiles = 3
    const mod = await loadStore()
    mod.openCreateAgent("p1")
    expect(mod.getSnapshot().createAgentUncommittedFiles).toBeNull()
    await vi.waitFor(() => expect(mod.getSnapshot().createAgentUncommittedFiles).toBe(3))
    mod.closeCreateAgent()
    expect(mod.getSnapshot().createAgentUncommittedFiles).toBeNull()
  })

  it("openCreateAgent seeds the copy checkbox from the bootstrap default", async () => {
    bootstrapExtra = { copy_uncommitted_changes_by_default: true }
    const mod = await loadStore()
    mod.openCreateAgent("p1")
    expect(mod.getSnapshot().createAgentCopyChanges).toBe(true)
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
    expect(mod.getSnapshot().createAgentCopyChanges).toBe(true)
    mod.submitNameDialog("feat")
    await vi.waitFor(() => expect(actionCalls.length).toBe(1))
    // Followed as an operation, so the form hears at once whether it started.
    expect(actionCalls[0].url).toBe("/api/v1/sessions?operation=1")
    expect(actionCalls[0].body).toEqual({
      kind: "new",
      project_id: "p1",
      name: "feat",
      copy_uncommitted_changes: true,
    })
  })
})

// A create's dialog closes when dux took it; a person who left first is told in
// a notice what dux did.
describe("a create dux took names what it made, for a person who left the dialog", () => {
  const creates = [
    ["createStandaloneAgent", (m: Store) => m.createStandaloneAgent("/home/u/site", "otter"), "the agent otter"],
    ["createStandaloneAgentInNewFolder", (m: Store) => m.createStandaloneAgentInNewFolder("otter"), "the agent otter"],
    ["attachWorktree", (m: Store) => m.attachWorktree("p1", "/home/u/wt", "otter"), "the agent otter"],
    ["forkAgent", (m: Store) => m.forkAgent("s1", "otter"), "the agent otter"],
    ["addProject", (m: Store) => m.addProject("/home/u/site", "site"), "the project site"],
  ] as const

  it.each(creates)("%s says dux made it when dux answers with what it made", async (_, act, thing) => {
    const mod = await loadStore()
    actionOkStatus = 201
    actionOkBody = { id: "x1" }
    const answer = await act(mod)
    expect(answer.kind).toBe("went")
    expect(answer.kind === "went" && proseText(answer.made as Prose)).toMatch(
      new RegExp(`^dux (created|added) ${thing}\\.$`),
    )
  })

  it.each(creates)("%s says dux made it when the record it answers with already ended well", async (_, act, thing) => {
    const mod = await loadStore()
    actionAnswer = () => acceptedWith(record("succeeded", { created: ["x1"] }))
    const answer = await act(mod)
    expect(answer.kind === "went" && proseText(answer.made as Prose)).toMatch(
      new RegExp(`^dux (created|added) ${thing}\\.$`),
    )
  })

  // Holds a create past the app's wait, checks the notice that says dux has
  // not answered, then lets dux answer it as `answer` sets up.
  async function lateCreate(act: (m: Store) => Promise<unknown>, thing: string, answer: () => void) {
    bootstrapExtra = { new_agent_request_timeout_seconds: 45 }
    const mod = await loadStore()
    vi.useFakeTimers({ shouldAdvanceTime: true })
    try {
      let release: () => void = () => {}
      beforeAnswer = () => new Promise<void>((resolve) => (release = resolve))
      let answered: unknown = null
      void act(mod).then((a) => (answered = a))
      await vi.waitFor(() => expect(actionCalls).toHaveLength(1))
      await vi.advanceTimersByTimeAsync(44_000)
      expect(answered).toBeNull()
      expect(alerts).toEqual([])
      await vi.advanceTimersByTimeAsync(1_000)
      await vi.waitFor(() => expect(answered).toEqual({ kind: "unanswered", later: expect.any(Promise) }))
      expect(alerts).toHaveLength(1)
      expect(alerts[0].tone).toBe("warning")
      expect(alerts[0].id).toBeDefined()
      expect(alerts[0].text).toMatch(
        new RegExp(
          `^The server has not answered the request to (create|add) ${thing} after 45 seconds\\. It may still appear in the list, so look there before (creating|adding) it again\\.$`,
        ),
      )
      answer()
      release()
      await vi.advanceTimersByTimeAsync(100)
    } finally {
      vi.useRealTimers()
    }
    return mod
  }

  // The request runs on past the app's wait; dux's answer to it takes the place
  // of the notice that said dux had not answered.
  it.each(creates)("%s frees its dialog once the app's wait passes, and tells dux's late refusal in its notice's place", async (_, act, thing) => {
    await lateCreate(act, thing, () => {
      actionFails = true
      actionStatus = 422
      actionReason = "refused"
    })
    await vi.waitFor(() => expect(alerts).toHaveLength(2))
    expect(alerts[1]).toEqual({ tone: "error", text: "the server said no", id: alerts[0].id })
    expect(raised).toEqual([])
  })

  // dux's own status, keyed with the record's id and sent to the browser that
  // asked, tells how the create goes and ends.
  it.each(creates)("%s takes its notice away and says nothing of its own, when dux's late answer is that it took it", async (_, act, thing) => {
    const mod = await lateCreate(act, thing, () => {
      actionAnswer = () => acceptedWith(record("running"))
    })
    await vi.waitFor(() => expect(alerts).toHaveLength(2))
    expect(alerts[1]).toEqual({ tone: "dismissed", text: "", id: alerts[0].id })
    mod.eventsSocket.onEvent({ event: "status", key: "op-1", tone: "success", message: `dux made ${thing}.` })
    expect(raised).toEqual([])
    expect(vi.mocked(toast.success).mock.calls).toEqual([[`dux made ${thing}.`, expect.anything()]])
  })

  it("says in the place of its notice that somebody is attached when that is dux's late answer to a create", async () => {
    await lateCreate((m) => m.forkAgent("s1", "otter"), "the agent otter", () => {
      actionFails = true
      actionStatus = 409
      actionReason = "attached"
      actionData = {
        message: "Firefox is attached to Claude.",
        segments: ["Firefox is attached to ", { name: "Claude", quoted: false }, "."],
        blockers: [{ surface: "browser", driving: true, target: { kind: "tab", id: "t1" }, key: "k1" }],
      }
    })
    await vi.waitFor(() => expect(alerts).toHaveLength(2))
    // A create dux held back is one it did not make, said as a refusal.
    expect(alerts[1]).toEqual({ tone: "error", text: "Firefox is attached to Claude.", id: alerts[0].id })
    expect(raised).toEqual([])
  })

  // A dialog the person left before the wait passed awaits no late answer;
  // the fork form still open on the create does.
  it.each(["a dialog the person left", "the fork form still open"])(
    "reports a fault of the app's that comes after the app's wait has passed, once, for %s",
    async (form) => {
      bootstrapExtra = { new_agent_request_timeout_seconds: 45 }
      const mod = await loadStore()
      const { sessionsApi } = await import("./sessionsApi")
      const fault = new Error("the app broke")
      const unreadable = new Proxy(
        {},
        {
          has() {
            throw fault
          },
          get(_, key) {
            if (key === "then") return undefined
            throw fault
          },
        },
      )
      let release: () => void = () => {}
      const create = vi.spyOn(sessionsApi, "create").mockImplementation(
        () => new Promise((resolve) => (release = () => resolve(unreadable as never))),
      )
      const reporters = process.listeners("unhandledRejection")
      process.removeAllListeners("unhandledRejection")
      const reported: unknown[] = []
      process.on("unhandledRejection", (reason) => reported.push(reason))
      vi.useFakeTimers({ shouldAdvanceTime: true })
      try {
        let answered: unknown = null
        if (form === "the fork form still open") {
          mod.openForkAgent("s1")
          mod.submitNameDialog("otter")
        } else {
          void mod.forkAgent("s1", "otter").then((answer) => (answered = answer))
        }
        await vi.advanceTimersByTimeAsync(45_000)
        await vi.waitFor(() => expect(mod.getSnapshot().createAgentSubmitting).toBe(false))
        if (form === "a dialog the person left") {
          await vi.waitFor(() => expect(answered).toMatchObject({ kind: "unanswered" }))
        }
        release()
        await vi.waitFor(() => expect(reported).toEqual([fault]))
        await vi.advanceTimersByTimeAsync(100)
        expect(reported).toEqual([fault])
      } finally {
        vi.useRealTimers()
        process.removeAllListeners("unhandledRejection")
        for (const reporter of reporters) process.on("unhandledRejection", reporter)
        create.mockRestore()
      }
    },
  )

  it("frees the fork form and passes the fault on when sending its request throws", async () => {
    const mod = await loadStore()
    const { sessionsApi } = await import("./sessionsApi")
    const fault = new Error("the app broke")
    const create = vi.spyOn(sessionsApi, "create").mockImplementation(() => {
      throw fault
    })
    try {
      mod.openForkAgent("s1")
      expect(() => mod.submitNameDialog("otter")).toThrow(fault)
      expect(mod.getSnapshot().createAgentSubmitting).toBe(false)
      expect(mod.getSnapshot().createAgentTarget).toEqual({ kind: "fork", sessionId: "s1" })
    } finally {
      create.mockRestore()
    }
  })

  it.each([45, 0])("frees the fork form at once and passes the fault on when its sent request ends in a fault of the app's, with the app's wait at %d seconds", async (seconds) => {
    bootstrapExtra = { new_agent_request_timeout_seconds: seconds }
    const mod = await loadStore()
    const { sessionsApi } = await import("./sessionsApi")
    const fault = new Error("the app broke")
    // An answer the app cannot read throws while the answer is worked out.
    const unreadable = new Proxy(
      {},
      {
        has() {
          throw fault
        },
        // Not a promise: only what the app reads of the answer throws.
        get(_, key) {
          if (key === "then") return undefined
          throw fault
        },
      },
    )
    const create = vi.spyOn(sessionsApi, "create").mockResolvedValue(unreadable as never)
    // The fault goes on to the page's own report of an unhandled rejection.
    const reporters = process.listeners("unhandledRejection")
    process.removeAllListeners("unhandledRejection")
    const reported: unknown[] = []
    process.on("unhandledRejection", (reason) => reported.push(reason))
    try {
      mod.openForkAgent("s1")
      mod.submitNameDialog("otter")
      expect(mod.getSnapshot().createAgentSubmitting).toBe(true)
      await vi.waitFor(() => expect(mod.getSnapshot().createAgentSubmitting).toBe(false))
      expect(mod.getSnapshot().createAgentTarget).toEqual({ kind: "fork", sessionId: "s1" })
      await vi.waitFor(() => expect(reported).toEqual([fault]))
      expect(alerts).toEqual([])
    } finally {
      process.removeAllListeners("unhandledRejection")
      for (const reporter of reporters) process.on("unhandledRejection", reporter)
      create.mockRestore()
    }
  })

  it.each(creates)("%s says dux is making it, never that it made it, while its record runs", async (_, act, thing) => {
    const mod = await loadStore()
    actionAnswer = () => acceptedWith(record("running"))
    const answer = await act(mod)
    expect(answer.kind === "went" && proseText(answer.made as Prose)).toMatch(
      new RegExp(`^dux is (creating|adding) ${thing}\\.$`),
    )
  })

  // The dialog closed when dux took it; dux's own status, sent to this browser,
  // tells that it then failed, and the app says nothing of its own.
  it.each(creates)("%s leaves the failure of a create dux took to dux's own status", async (_, act) => {
    const mod = await loadStore()
    actionAnswer = () => acceptedWith(record("running"))
    expect((await act(mod)).kind).toBe("went")
    mod.eventsSocket.onEvent({ event: "status", key: "op-1", tone: "error", message: "The disk under ~/code is full." })
    await new Promise((resolve) => setTimeout(resolve, 10))
    expect(toast.error).toHaveBeenCalledTimes(1)
    expect(alerts).toEqual([])
    expect(operationCalls).toEqual([])
  })

  // dux's own status for the same record is not shown as well.
  it.each(creates)("%s tells once, in its dialog, a create whose record had already failed when dux answered", async (_, act) => {
    const mod = await loadStore()
    actionAnswer = () => acceptedWith(record("failed", { message: "The disk is full." }))
    expect(await act(mod)).toEqual({ kind: "refused", message: "The disk is full.", notice: "error" })
    mod.eventsSocket.onEvent({ event: "status", key: "op-1", tone: "error", message: "The disk is full." })
    expect(toast.error).not.toHaveBeenCalled()
  })

  it("tells once a New agent create whose record had already failed when dux answered", async () => {
    const mod = await loadStore()
    actionAnswer = () => acceptedWith(record("failed", { message: "The disk is full." }))
    mod.openCreateAgent("p1")
    mod.submitNameDialog("feat")
    await vi.waitFor(() => expect(mod.getSnapshot().createAgentTarget).toBeNull())
    mod.eventsSocket.onEvent({ event: "status", key: "op-1", tone: "error", message: "The disk is full." })
    expect(alerts.filter((a) => a.tone === "error")).toEqual([{ tone: "error", text: "The disk is full.", id: undefined }])
    expect(toast.error).toHaveBeenCalledTimes(1)
  })

  it.each(creates)("%s shows dux's sentence once, as information, when dux took it without a record", async (_, act) => {
    const mod = await loadStore()
    actionAnswer = withoutRecord
    expect(await act(mod)).toEqual({ kind: "went" })
    expect(raised).toEqual([{ tone: "info", text: UNRECORDED, id: undefined }])
    expect(alerts).toEqual([])
  })

  it("forkAgent shows dux's sentence once, in place of its notice, when dux took it without a record after the app's wait", async () => {
    await lateCreate((m) => m.forkAgent("s1", "otter"), "the agent otter", () => {
      actionAnswer = withoutRecord
    })
    await vi.waitFor(() => expect(raised).toHaveLength(1))
    expect(raised).toEqual([{ tone: "info", text: UNRECORDED, id: alerts[0].id }])
    expect(alerts).toHaveLength(1)
  })

  it("shows dux's sentence once, as information, when dux took a New agent create without a record", async () => {
    const mod = await loadStore()
    actionAnswer = withoutRecord
    mod.openCreateAgent("p1")
    mod.submitNameDialog("feat")
    await vi.waitFor(() => expect(mod.getSnapshot().createAgentTarget).toBeNull())
    expect(raised).toEqual([{ tone: "info", text: UNRECORDED, id: undefined }])
    expect(alerts).toEqual([])
  })

  it.each([
    ["addProjectCheckoutDefault", (m: Store) => m.addProjectCheckoutDefault("/home/u/site", "site")],
    ["addProjectCreateInitialCommit", (m: Store) => m.addProjectCreateInitialCommit("/home/u/site", "site")],
    ["initProject", (m: Store) => m.initProject("/home/u/site", "site")],
  ] as const)("%s shows dux's sentence once, as information, when dux took it without a record", async (_, act) => {
    const mod = await loadStore()
    actionAnswer = withoutRecord
    act(mod)
    await vi.waitFor(() => expect(raised).toEqual([{ tone: "info", text: UNRECORDED, id: undefined }]))
    expect(alerts).toEqual([])
  })

  // A sentence of dux's that is empty is no sentence: the app's own stands in.
  it.each(creates)("%s says in the app's own words a refusal whose record failed with no sentence", async (_, act) => {
    const mod = await loadStore()
    actionAnswer = () => acceptedWith(record("failed"))
    const answer = await act(mod)
    expect(answer.kind).toBe("refused")
    expect(answer.kind === "refused" && answer.message).toMatch(/^dux did not .+ and did not say why\. Try again\.$/)
  })

  it("says in the app's own words a New agent create whose record failed with no sentence", async () => {
    const mod = await loadStore()
    actionAnswer = () => acceptedWith(record("failed"))
    mod.openCreateAgent("p1")
    mod.submitNameDialog("feat")
    await vi.waitFor(() => expect(alerts.filter((a) => a.tone === "error")).toHaveLength(1))
    expect(alerts.filter((a) => a.tone === "error")[0].text).toBe("Could not create the agent.")
  })

  it.each([
    ["addProjectCheckoutDefault", (m: Store) => m.addProjectCheckoutDefault("/home/u/site", "site")],
    ["initProject", (m: Store) => m.initProject("/home/u/site", "site")],
  ] as const)("%s says in the app's own words an add whose record failed with no sentence", async (_, act) => {
    const mod = await loadStore()
    actionAnswer = () => acceptedWith(record("failed", { kind: "project.add" }))
    act(mod)
    await vi.waitFor(() => expect(alerts.filter((a) => a.tone === "error")).toHaveLength(1))
    expect(alerts.filter((a) => a.tone === "error")[0].text).toBe(
      "dux did not add the project and did not say why. Try again.",
    )
  })

  it.each([
    ["forkAgent", (m: Store) => m.forkAgent("s1", "otter")],
    ["attachPullRequest", (m: Store) => m.attachPullRequest("s1", "#7")],
  ] as const)("%s says in the app's own words that dux took it without a record, when dux's sentence is empty", async (_, act) => {
    const mod = await loadStore()
    actionAnswer = () => json({ message: "" }, 202, { "x-dux-accepted": "without-record" })
    await act(mod)
    expect(raised).toHaveLength(1)
    expect(raised[0].tone).toBe("info")
    expect(raised[0].text).toBe("dux took the request but keeps no record of it, so it cannot say how it ends. Look in the list to see what it did.")
  })

  // A record that ended partly done made only part of it: dux's status says which.
  it.each(creates)("%s never says dux made it when the record it answers with ended partly done", async (_, act) => {
    const mod = await loadStore()
    actionAnswer = () => acceptedWith(record("partial", { message: "dux made the agent but could not start it." }))
    expect(await act(mod)).toEqual({ kind: "went" })
    expect(raised).toEqual([])
  })

  it.each([
    ["addProjectCheckoutDefault", (m: Store) => m.addProjectCheckoutDefault("/home/u/site", "site")],
    ["addProjectCreateInitialCommit", (m: Store) => m.addProjectCreateInitialCommit("/home/u/site", "site")],
    ["initProject", (m: Store) => m.initProject("/home/u/site", "site")],
  ] as const)("%s tells once an add whose record had already failed when dux answered", async (_, act) => {
    const mod = await loadStore()
    actionAnswer = () => acceptedWith(record("failed", { kind: "project.add", message: "The disk is full." }))
    act(mod)
    await vi.waitFor(() => expect(toast.error).toHaveBeenCalledTimes(1))
    mod.eventsSocket.onEvent({ event: "status", key: "op-1", tone: "error", message: "The disk is full." })
    expect(alerts.filter((a) => a.tone === "error")).toEqual([{ tone: "error", text: "The disk is full.", id: undefined }])
    expect(toast.error).toHaveBeenCalledTimes(1)
  })

  it.each([
    ["addProjectCheckoutDefault", (m: Store) => m.addProjectCheckoutDefault("/home/u/site", "site")],
    ["addProjectCreateInitialCommit", (m: Store) => m.addProjectCreateInitialCommit("/home/u/site", "site")],
    ["initProject", (m: Store) => m.initProject("/home/u/site", "site")],
  ] as const)("%s leaves the failure of an add dux took to dux's own status", async (_, act) => {
    const mod = await loadStore()
    actionAnswer = () => acceptedWith(record("running", { kind: "project.add" }))
    act(mod)
    await vi.waitFor(() => expect(actionCalls).toHaveLength(1))
    await new Promise((resolve) => setTimeout(resolve, 10))
    mod.eventsSocket.onEvent({ event: "status", key: "op-1", tone: "error", message: "The disk under ~/code is full." })
    expect(toast.error).toHaveBeenCalledTimes(1)
    expect(alerts).toEqual([])
    expect(operationCalls).toEqual([])
  })
})

describe("attaching a pull request that dux has not answered", () => {
  it("frees its dialog once the app's wait passes, saying dux has not answered and where to look", async () => {
    bootstrapExtra = { new_agent_request_timeout_seconds: 45 }
    const mod = await loadStore()
    vi.useFakeTimers({ shouldAdvanceTime: true })
    try {
      beforeAnswer = () => new Promise<void>(() => {})
      let answered: unknown = null
      void mod.attachPullRequest("s1", "#7").then((answer) => (answered = answer))
      await vi.waitFor(() => expect(actionCalls).toHaveLength(1))
      await vi.advanceTimersByTimeAsync(44_000)
      expect(answered).toBeNull()
      await vi.advanceTimersByTimeAsync(1_000)
      await vi.waitFor(() => expect(answered).toEqual({ kind: "unanswered", later: expect.any(Promise) }))
      expect(alerts).toEqual([
        {
          tone: "warning",
          text: "The server has not answered the request to attach the pull request #7 to the agent after 45 seconds. It may already be attached, so look at the agent's pull requests before attaching it again.",
          id: expect.any(String),
        },
      ])
    } finally {
      vi.useRealTimers()
    }
  })

  // Holds the attach past the app's wait, then lets dux answer it.
  async function lateAttach(answer: () => void) {
    bootstrapExtra = { new_agent_request_timeout_seconds: 45 }
    const mod = await loadStore()
    vi.useFakeTimers({ shouldAdvanceTime: true })
    try {
      let release: () => void = () => {}
      beforeAnswer = () => new Promise<void>((resolve) => (release = resolve))
      void mod.attachPullRequest("s1", "#7")
      await vi.waitFor(() => expect(actionCalls).toHaveLength(1))
      await vi.advanceTimersByTimeAsync(45_000)
      expect(alerts).toHaveLength(1)
      answer()
      release()
      await vi.advanceTimersByTimeAsync(100)
    } finally {
      vi.useRealTimers()
    }
    return mod
  }

  // dux's own status, keyed with the record's id and sent to the browser that
  // asked, tells how the attach goes and ends.
  it.each([
    ["that it took the attach", "running", "success", "dux attached the pull request #7 to agent feat."],
    ["a record that already ended well", "succeeded", "success", "dux attached the pull request #7 to agent feat."],
    ["a record that ended partly done", "partial", "warning", "dux attached it but could not look it up."],
  ] as const)(
    "takes its notice away and says nothing of its own when dux's late answer is %s",
    async (_, state, tone, said) => {
      const mod = await lateAttach(() => {
        actionAnswer = () => acceptedWith(record(state, { kind: "pull-request.attach" }))
      })
      await vi.waitFor(() => expect(alerts).toHaveLength(2))
      expect(alerts[1]).toEqual({ tone: "dismissed", text: "", id: alerts[0].id })
      mod.eventsSocket.onEvent({ event: "status", key: "op-1", tone, message: said })
      expect(raised).toEqual([])
      const shown = vi.mocked(tone === "success" ? toast.success : toast.warning).mock.calls
      expect(shown.filter(([text]) => typeof text === "string")).toEqual([[said, expect.anything()]])
    },
  )

  it("shows dux's sentence once, as information, when dux took the attach without a record", async () => {
    const mod = await loadStore()
    actionAnswer = withoutRecord
    expect(await mod.attachPullRequest("s1", "#7")).toEqual({ kind: "went" })
    expect(raised).toEqual([{ tone: "info", text: UNRECORDED, id: undefined }])
    expect(alerts).toEqual([])
  })

  it("shows dux's sentence once, in place of its notice, when dux's late answer took the attach without a record", async () => {
    await lateAttach(() => {
      actionAnswer = withoutRecord
    })
    await vi.waitFor(() => expect(raised).toEqual([{ tone: "info", text: UNRECORDED, id: alerts[0].id }]))
    expect(alerts).toHaveLength(1)
  })

  it("says in the place of its notice that somebody is attached when that is dux's late answer", async () => {
    await lateAttach(() => {
      actionFails = true
      actionStatus = 409
      actionReason = "attached"
      actionData = {
        message: "Firefox is attached to Claude.",
        segments: ["Firefox is attached to ", { name: "Claude", quoted: false }, "."],
        blockers: [{ surface: "browser", driving: true, target: { kind: "tab", id: "t1" }, key: "k1" }],
      }
    })
    await vi.waitFor(() => expect(alerts).toHaveLength(2))
    expect(alerts[1]).toEqual({ tone: "warning", text: "Firefox is attached to Claude.", id: alerts[0].id })
    expect(raised).toEqual([])
  })
})

// The Attach to branch dialog is the one caller of `createAgent`: it shows the
// sentence, and raises the notice the answer names only once it was left. No
// answer is left for the status stream to say.
describe("createAgent answers the dialog with the notice for a person who left it", () => {
  it.each([
    ["an error for a reasonless refusal", 400, null, "error"],
    ["an error for a reasonless 409", 409, null, "error"],
    ["an error for a reasonless 422", 422, null, "error"],
    ["an error for a create another holds back", 409, "create-in-flight", "error"],
    ["an error for something in the way", 409, "in-the-way", "error"],
    ["an error for a 422 refused before anything started", 422, "refused", "error"],
  ] as const)("names %s, and raises nothing itself", async (_, status, reason, notice) => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = status
    actionReason = reason
    expect(await mod.createAgent("p1", "feat")).toEqual({
      kind: "refused",
      message: "the server said no",
      notice,
    })
    expect(toast.error).not.toHaveBeenCalled()
  })
})

describe("store write actions surface REST errors as a toast", () => {
  it("detachPullRequest shows an error toast on a non-2xx", async () => {
    const mod = await loadStore()
    actionFails = true
    mod.detachPullRequest("s1", { host: "github.com", owner_repo: "o/r", number: 12 })
    await vi.waitFor(() => expect(toast.error).toHaveBeenCalled())
    expect(vi.mocked(toast.error).mock.calls[0][0]).toContain(
      "the server said no",
    )
  })

  it("refreshPullRequests shows the refusal as an error toast", async () => {
    const mod = await loadStore()
    actionFails = true
    mod.refreshPullRequests("s1")
    await vi.waitFor(() => expect(toast.error).toHaveBeenCalled())
    expect(vi.mocked(toast.error).mock.calls[0][0]).toContain("the server said no")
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

  // The answer is the delete's to show: the status stream does not repeat it.
  it.each([null, "in-the-way"])("deleteSession raises dux's sentence, its names as chips, on a 409 (reason %s)", async (reason) => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = 409
    actionReason = reason
    actionData = {
      message: "A tab of feat is still starting.",
      segments: ["A tab of ", { name: "feat", quoted: false }, " is still starting."],
    }
    expect(await mod.deleteSession("s1", true)).toBeNull()
    const said = reason === null ? "the server said no" : "A tab of feat is still starting."
    expect(alerts).toEqual([{ tone: "error", text: said, id: undefined }])
    // dux's sentence with a name is drawn with its chip; a plain one stays text.
    expect(typeof vi.mocked(toast.error).mock.calls[0][0]).toBe(reason === null ? "string" : "object")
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

const discarded = {
  path: "notes.md",
  status: "??",
  additions: 1,
  deletions: 0,
  binary: false,
  diff_excluded: false,
}

const listedTerminal = {
  id: "st-1",
  owner: { kind: "standalone", cwd_label: "~" },
  label: "Terminal 1",
  has_output: false,
  foreground_cmd: null,
}

// What a confirm dialog's change answers the dialog: it went (done, or taken to
// run on), its target is gone, or a sentence for every other answer, with the
// notice to raise for a person who has left the dialog; the change itself
// raises none.
describe("a confirmed change answers the dialog that asked for it", () => {
  const guarded = [
    ["killSessionPty", (m: Store) => m.killSessionPty("s1", true)],
    ["stopTab", (m: Store) => m.stopTab("s1", "t1")],
    ["closeTab", (m: Store) => m.closeTab("s1", "t1")],
    ["deleteTerminalRow", (m: Store) => m.deleteTerminalRow("trow-1")],
    ["reconnectSession", (m: Store) => m.reconnectSession("s1", true)],
    ["discardFile", (m: Store) => m.discardFile("s1", discarded)],
    ["changeBaseBranch", (m: Store) => m.changeBaseBranch("p1", "release")],
    ["checkoutDefaultBranch", (m: Store) => m.checkoutDefaultBranch("p1")],
    ["attachPullRequest", (m: Store) => m.attachPullRequest("s1", "#123")],
  ] as const

  it.each(guarded)("%s went when dux did it", async (_, act) => {
    const mod = await loadStore()
    expect(await act(mod)).toEqual({ kind: "went" })
  })

  // A 202 carries no body the change needs: a discard's has no deleted count.
  it.each(guarded)("%s went when dux took it to run on", async (_, act) => {
    const mod = await loadStore()
    actionOkStatus = 202
    expect(await act(mod)).toEqual({ kind: "went" })
  })

  it.each(
    guarded.flatMap(([name, act]) =>
      (
        [
          ["unreadable", 400, "invalid", "error"],
          ["refused", 422, "refused", "error"],
          ["driven", 423, "driven", "error"],
          ["in the way", 409, "in-the-way", "error"],
          ["failed", 500, "failed", "error"],
          ["not answered", 503, "no-answer", "warning"],
        ] as const
      ).map(
        ([kind, status, reason, notice]) => [name, kind, act, status, reason, notice] as const,
      ),
    ),
  )("%s keeps dux's sentence when %s, and raises nothing itself", async (_, __, act, status, reason, notice) => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = status
    actionReason = reason
    expect(await act(mod)).toEqual({ kind: "refused", message: "the server said no", notice })
    expect(alerts).toEqual([])
  })

  it.each(guarded)("%s keeps the names dux sent as chips", async (_, act) => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = 422
    actionReason = "refused"
    actionData = { segments: ["the server said ", { name: "no", quoted: false }] }
    expect(await act(mod)).toMatchObject({
      kind: "refused",
      message: ["the server said ", { name: "no", quoted: false }],
    })
  })

  it.each(guarded)("%s says what was not done when dux gave no sentence", async (_, act) => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = 422
    actionReason = "refused"
    actionData = { message: undefined }
    const answer = await act(mod)
    expect(answer).toMatchObject({ kind: "refused", notice: "error" })
    expect(answer.kind === "refused" && answer.message).toMatch(
      /^dux did not [a-z' ]+ and did not say why\. Try again\.$/,
    )
  })

  // The sign-in gate stopped it, so nothing was sent or changed.
  it.each(
    guarded.flatMap(([name, act]) =>
      (
        [
          ["the session ended", 401, "auth-required", "dux refused this because this browser's session ended, so nothing was done. Sign in again, then retry."],
          ["the address is blocked", 403, "blocked", "dux refused this because it blocks the address this browser connects from, so nothing was done. Whoever runs dux can remove the block, then retry."],
          ["the sign-in is misconfigured", 503, "auth-config-invalid", "dux refused this because its sign-in is misconfigured, so nothing was done. Whoever runs dux can fix the sign-in settings, then retry."],
        ] as const
      ).map(([why, status, reason, said]) => [name, why, act, status, reason, said] as const),
    ),
  )("%s says the sign-in gate's sentence when %s", async (_, __, act, status, reason, said) => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = status
    actionReason = reason
    expect(await act(mod)).toEqual({ kind: "refused", message: said, notice: "error" })
  })

  it.each(guarded)("%s says it is unknown whether it was done when no reply came", async (_, act) => {
    const mod = await loadStore()
    actionThrows = true
    const answer = await act(mod)
    expect(answer).toMatchObject({ kind: "refused", notice: "warning" })
    expect(answer.kind === "refused" && answer.message).toMatch(
      /^dux did not answer, so it is not known whether it could [a-z' ]+\. Look before trying again\.$/,
    )
  })

  it.each([
    ["killSessionPty", "session", (m: Store) => m.killSessionPty("s1", true)],
    ["reconnectSession", "session", (m: Store) => m.reconnectSession("s1", true)],
    ["stopTab", "tab", (m: Store) => m.stopTab("s1", "t1")],
    ["stopTab", "session", (m: Store) => m.stopTab("s1", "t1")],
    ["closeTab", "tab", (m: Store) => m.closeTab("s1", "t1")],
    ["closeTab", "session", (m: Store) => m.closeTab("s1", "t1")],
    ["deleteTerminalRow", "terminal-row", (m: Store) => m.deleteTerminalRow("trow-1")],
    ["deleteTerminal", "terminal", (m: Store) => m.deleteTerminal("st-1")],
    ["discardFile", "session", (m: Store) => m.discardFile("s1", discarded)],
    ["changeBaseBranch", "project", (m: Store) => m.changeBaseBranch("p1", "release")],
    ["checkoutDefaultBranch", "project", (m: Store) => m.checkoutDefaultBranch("p1")],
    ["attachPullRequest", "session", (m: Store) => m.attachPullRequest("s1", "#123")],
  ] as const)("%s says its target is gone when dux no longer knows the %s", async (_, subject, act) => {
    workspaceTerminals = [listedTerminal]
    const mod = await loadStore()
    actionFails = true
    actionStatus = 404
    actionReason = "unknown"
    actionSubject = subject
    const answer = await act(mod)
    expect(answer.kind).toBe("gone")
    expect(answer.kind === "gone" && proseText(answer.message as Prose)).toMatch(
      /^(The [a-z-]+|Terminal \d+).* no longer exists, so nothing was done\.$/,
    )
    expect(actionCalls).toHaveLength(1)
  })

  it.each([
    ["changeBaseBranch", (m: Store) => m.changeBaseBranch("p1", "release"), "project", "The project ", "web"],
    ["deleteTerminal", (m: Store) => m.deleteTerminal("st-1"), "terminal", null, "Terminal 1"],
  ] as const)("%s names what no longer exists as a chip", async (_, act, subject, lead, name) => {
    workspaceTerminals = [listedTerminal]
    const mod = await loadStore()
    // dux drops the target from the list it pushes before it answers the request.
    beforeAnswer = async () => {
      await new Promise((resolve) => setTimeout(resolve, 0))
      mod.eventsSocket.onEvent({
        event: "workspace",
        rev: 9,
        workspace: {
          rev: 9,
          projects: [],
          sessions: [],
          terminals: [],
          sidebar: { groups: [], agentless_start: null },
        },
      } as never)
      await vi.waitFor(() => {
        expect(mod.getSnapshot().spine?.projects).toEqual([])
        expect(mod.getSnapshot().spine?.terminals).toEqual([])
      })
    }
    actionFails = true
    actionStatus = 404
    actionReason = "unknown"
    actionSubject = subject
    expect(await act(mod)).toEqual({
      kind: "gone",
      message: [...(lead === null ? [] : [lead]), { name, quoted: false }, " no longer exists, so nothing was done."],
    })
  })

  // The notice for a person who left carries dux's own sentence, its names as chips.
  it("killSessionPty keeps dux's sentence when somebody is attached", async () => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = 409
    actionReason = "attached"
    const sentence = ["Firefox is attached to ", { name: "Claude", quoted: false }, "."]
    actionData = {
      message: "Firefox is attached to Claude.",
      segments: sentence,
      blockers: [{ surface: "browser", driving: true, target: { kind: "tab", id: "t1" }, key: "k1" }],
    }
    expect(await mod.killSessionPty("s1", true)).toMatchObject({ kind: "attached", message: sentence })
  })

  it.each(guarded)("%s keeps the dialog open when dux does not know the route", async (_, act) => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = 404
    actionReason = "unknown"
    actionSubject = "route"
    expect(await act(mod)).toMatchObject({ kind: "refused" })
  })

  // The New agent form under the prompt goes only with a create dux took.
  it("confirmCreateWithExistingBranch closes the New agent form once the create went, and keeps it on a refusal", async () => {
    const mod = await loadStore()
    mod.openCreateAgent("p1")
    actionFails = true
    actionStatus = 409
    actionReason = "existing-branch"
    actionData = { existing_branch: { name: "feat", location: "local" } }
    mod.submitNameDialog("feat")
    await vi.waitFor(() => expect(mod.getSnapshot().existingBranchTarget).not.toBeNull())

    actionStatus = 422
    actionReason = "refused"
    actionData = {}
    expect(await mod.confirmCreateWithExistingBranch()).toEqual({
      kind: "refused",
      message: "the server said no",
      notice: "error",
    })
    expect(mod.getSnapshot().createAgentTarget).toEqual({ kind: "new", projectId: "p1" })
    expect(actionCalls.at(-1)?.body).toMatchObject({ use_existing_branch: true })

    actionFails = false
    actionOkStatus = 202
    expect(await mod.confirmCreateWithExistingBranch()).toEqual({
      kind: "went",
      made: ["dux is creating the agent ", { name: "feat", quoted: false }, "."],
    })
    expect(mod.getSnapshot().createAgentTarget).toBeNull()
  })

  async function conflictOn(mod: Store) {
    mod.openCreateAgent("p1")
    actionFails = true
    actionStatus = 409
    actionReason = "existing-branch"
    actionData = { existing_branch: { name: "feat", location: "local" } }
    mod.submitNameDialog("feat")
    await vi.waitFor(() => expect(mod.getSnapshot().existingBranchTarget).not.toBeNull())
    actionData = {}
  }

  it("confirmCreateWithExistingBranch leaves a New agent form opened after the person cancelled", async () => {
    const mod = await loadStore()
    await conflictOn(mod)
    let answer: ((resp: Response) => void) | null = null
    const create = stubRoutedFetch((url) => url === "/api/v1/sessions", fetchMock)
    create.mockImplementationOnce(
      () => new Promise<Response>((resolve) => (answer = resolve)),
    )
    const created = mod.confirmCreateWithExistingBranch()
    await vi.waitFor(() => expect(answer).not.toBeNull())

    mod.closeExistingBranch()
    mod.closeCreateAgent()
    mod.openCreateAgent("p1")
    const other = mod.getSnapshot().createAgentTarget
    answer!(new Response(null, { status: 202 }))
    expect(await created).toEqual({
      kind: "went",
      made: ["dux is creating the agent ", { name: "feat", quoted: false }, "."],
    })
    expect(mod.getSnapshot().createAgentTarget).toBe(other)
  })

  it("confirmCreateWithExistingBranch warns to look in the list, in dux's words, when dux did not hear back", async () => {
    const mod = await loadStore()
    await conflictOn(mod)
    actionStatus = 503
    actionReason = "no-answer"
    const answer = await mod.confirmCreateWithExistingBranch()
    expect(answer).toMatchObject({ kind: "refused", notice: "warning" })
    expect(answer.kind === "refused" && proseText(answer.message as Prose)).toBe(
      "It is not known whether the agent feat was created. The server said no. Look in the list before trying again.",
    )
    expect(mod.getSnapshot().createAgentTarget).toEqual({ kind: "new", projectId: "p1" })
  })

  it("confirmCreateWithExistingBranch warns to look in the list when no answer came", async () => {
    const mod = await loadStore()
    await conflictOn(mod)
    actionThrows = true
    const answer = await mod.confirmCreateWithExistingBranch()
    expect(answer).toMatchObject({ kind: "refused", notice: "warning" })
    expect(answer.kind === "refused" && proseText(answer.message as Prose)).toBe(
      "It is not known whether the agent feat was created, because no answer from dux says so. Look in the list before trying again.",
    )
    expect(mod.getSnapshot().createAgentTarget).toEqual({ kind: "new", projectId: "p1" })
  })

  it("confirmCreateWithExistingBranch says the project is gone when dux no longer knows it", async () => {
    const mod = await loadStore()
    await conflictOn(mod)
    actionStatus = 404
    actionReason = "unknown"
    actionSubject = "project"
    expect(await mod.confirmCreateWithExistingBranch()).toEqual({
      kind: "gone",
      message: ["The project ", { name: "web", quoted: false }, " no longer exists, so nothing was done."],
    })
  })
})

// Lets every answer already in flight be read and acted on.
async function settle() {
  for (let i = 0; i < 5; i++) await new Promise((resolve) => setTimeout(resolve, 0))
}

const prKey = { host: "github.com", owner_repo: "o/r", number: 12 }

// The agent, tab, terminal, push and pull actions. A dialog's change answers
// its dialog; the rest answer nothing.
const actedOn = [
  ["reconnectSession", (m: Store) => m.reconnectSession("s1", false), "dialog"],
  ["killSessionPty", (m: Store) => m.killSessionPty("s1"), "dialog"],
  ["rerunStartupCommand", (m: Store) => m.rerunStartupCommand("s1"), "notice"],
  ["recreateWorkingCopy", (m: Store) => m.recreateWorkingCopy("s1", true), "notice"],
  ["startDormantTab", (m: Store) => m.startDormantTab("s1", "t1"), "notice"],
  ["closeTab", (m: Store) => m.closeTab("s1", "t1"), "dialog"],
  ["stopTab", (m: Store) => m.stopTab("s1", "t1"), "dialog"],
  ["makeTabFirst", (m: Store) => m.makeTabFirst("s1", "t1"), "notice"],
  ["deleteTerminal", (m: Store) => m.deleteTerminal("st-1"), "dialog"],
  ["deleteTerminalRow", (m: Store) => m.deleteTerminalRow("trow-1"), "dialog"],
  ["pushAgentBranch", (m: Store) => m.pushAgentBranch("s1"), "notice"],
  ["pullAgentBranch", (m: Store) => m.pullAgentBranch("s1"), "notice"],
] as const

// dux tells how work it took under a record ends in its own status notice, so
// the app raises nothing and follows no record while the record runs.
describe("an action dux took to run on under its record", () => {
  it.each(actedOn)("%s is taken while its record runs, and the app tells nothing of its own", async (_, act, asks) => {
    workspaceTerminals = [listedTerminal]
    const mod = await loadStore()
    actionAnswer = () => acceptedWith(record("running", { message: "dux's own words." }))
    const settled = await act(mod)
    await settle()
    if (asks === "dialog") expect(settled).toEqual({ kind: "went" })
    // Starting a tab also selects it, which saves the focused tab beside it.
    expect(actionCalls.filter((call) => !call.url.endsWith("/focused-tab"))).toHaveLength(1)
    expect(alerts).toEqual([])
    expect(raised).toEqual([])
    expect(operationCalls).toEqual([])
  })

  // As for a create, the app tells it, and dux's status for the same record is
  // not shown as well.
  it.each(actedOn)("%s tells once a record that had already failed when dux answered", async (_, act, asks) => {
    workspaceTerminals = [listedTerminal]
    const mod = await loadStore()
    actionAnswer = () => acceptedWith(record("failed", { message: "dux's own words." }))
    const settled = await act(mod)
    await settle()
    mod.eventsSocket.onEvent({ event: "status", key: "op-1", tone: "error", message: "dux's own words." })
    if (asks === "dialog") {
      expect(settled).toEqual({ kind: "refused", message: "dux's own words.", notice: "error" })
      expect(toast.error).not.toHaveBeenCalled()
    } else {
      expect(alerts.filter((a) => a.tone === "error")).toEqual([
        { tone: "error", text: "dux's own words.", id: undefined },
      ])
      expect(toast.error).toHaveBeenCalledTimes(1)
    }
    expect(raised).toEqual([])
    expect(operationCalls).toEqual([])
  })

  it.each(actedOn)(
    "%s still tells once a record that had already failed when dux's status for it comes first",
    async (_, act, asks) => {
      workspaceTerminals = [listedTerminal]
      const mod = await loadStore()
      let statusSent = false
      beforeAnswer = () => {
        if (statusSent) return
        statusSent = true
        mod.eventsSocket.onEvent({
          event: "status",
          key: "op-1",
          tone: "error",
          message: "dux's own words.",
        })
      }
      actionAnswer = () => acceptedWith(record("failed", { message: "dux's own words." }))
      const settled = await act(mod)
      await settle()
      // dux's status for the record is taken away when its answer names the same
      // failed record, so only the one telling left is seen.
      expect(alerts[0]).toEqual({ tone: "dismissed", text: "", id: "op-1" })
      expect(vi.mocked(toast.error).mock.calls[0][0]).toBe("dux's own words.")
      if (asks === "dialog") {
        expect(settled).toEqual({ kind: "refused", message: "dux's own words.", notice: "error" })
        expect(alerts).toHaveLength(1)
        expect(toast.error).toHaveBeenCalledTimes(1)
      } else {
        expect(alerts[1]).toEqual({ tone: "error", text: "dux's own words.", id: undefined })
        expect(alerts).toHaveLength(2)
        expect(toast.error).toHaveBeenCalledTimes(2)
      }
      expect(raised).toEqual([])
      expect(operationCalls).toEqual([])
    },
  )

  it.each(actedOn)("%s shows dux's sentence once, as information, when dux took it without a record", async (_, act, asks) => {
    workspaceTerminals = [listedTerminal]
    const mod = await loadStore()
    actionAnswer = withoutRecord
    const settled = await act(mod)
    await settle()
    if (asks === "dialog") expect(settled).toEqual({ kind: "went" })
    expect(raised).toEqual([{ tone: "info", text: UNRECORDED, id: undefined }])
    expect(alerts).toEqual([])
  })
})

// A change to an agent's pull requests that took effect and could not be
// saved stays as the person left it, and dux's sentence is a warning.
describe("a pull-request change dux made and could not save", () => {
  const changes = [
    ["detachPullRequest", (m: Store) => m.detachPullRequest("s1", prKey)],
    ["hidePullRequest", (m: Store) => m.hidePullRequest("s1", prKey)],
    ["showPullRequest", (m: Store) => m.showPullRequest("s1", prKey)],
    ["setPullRequestSort", (m: Store) => m.setPullRequestSort("s1", "manual")],
    ["movePullRequest", (m: Store) => m.movePullRequest("s1", prKey, "up")],
    ["reorderPullRequests", (m: Store) => m.reorderPullRequests("s1", [prKey])],
  ] as const

  it.each(changes)("%s tells dux's sentence once as a warning", async (_, act) => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = 500
    actionReason = "half-saved"
    actionDone = "pull-requests"
    const sentence = ["dux changed ", { name: "#12", quoted: false }, " but could not save it."]
    actionData = { message: "dux changed #12 but could not save it.", segments: sentence }
    await act(mod)
    await settle()
    expect(alerts).toEqual([
      { tone: "warning", text: "dux changed #12 but could not save it.", id: undefined },
    ])
    expect(typeof vi.mocked(toast.warning).mock.calls[0][0]).toBe("object")
  })

  it("keeps a drag dux made and could not save", async () => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = 500
    actionReason = "half-saved"
    actionDone = "pull-requests"
    expect(await mod.reorderPullRequests("s1", [prKey])).toBe(true)
  })
})

// A list that changed under the change is put back as dux has it, with dux's
// sentence told once.
describe("a list change dux refused because the list changed", () => {
  const stale = () => {
    actionFails = true
    actionStatus = 409
    actionReason = "changed"
    actionSubject = "list"
    actionData = { message: "The list changed. Drag again." }
  }

  it("puts a pull-request drag back", async () => {
    const mod = await loadStore()
    stale()
    expect(await mod.reorderPullRequests("s1", [prKey])).toBe(false)
    expect(alerts).toEqual([{ tone: "error", text: "The list changed. Drag again.", id: undefined }])
  })

  it("puts a tab order back", async () => {
    const mod = await loadStore()
    stale()
    mod.reorderTabs("s1", ["t1"])
    expect(mod.getSnapshot().pendingTabOrder.s1).toBeDefined()
    await settle()
    expect(mod.getSnapshot().pendingTabOrder).toEqual({})
    expect(alerts).toEqual([{ tone: "error", text: "The list changed. Drag again.", id: undefined }])
  })
})

// Each refusal keeps dux's names as chips, and says what was not done in a
// full sentence of the app's own when dux gave none.
describe("the refusals beside these actions", () => {
  const refusals = [
    ["addTab", (m: Store) => m.addTab("s1")],
    ["stopAllRunning", (m: Store) => void m.stopAllRunning({ agents: ["s1"], terminals: [], blockers: [] })],
    ["pullProject", (m: Store) => m.pullProject("p1")],
  ] as const

  it.each(refusals)("%s keeps the names dux sent as chips", async (_, act) => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = 500
    actionReason = "failed"
    const sentence = ["The agent ", { name: "otter", quoted: false }, " could not do it."]
    actionData = { message: "The agent otter could not do it.", segments: sentence }
    act(mod)
    await settle()
    expect(alerts).toEqual([{ tone: "error", text: "The agent otter could not do it.", id: undefined }])
    expect(typeof vi.mocked(toast.error).mock.calls[0][0]).toBe("object")
  })
})

// A change dux did not make is answered by its reason, and only the code that
// asked tells it: once, in dux's words, with its names as chips.
describe("a change dux did not make is told once by the code that asked", () => {
  const actions = [
    ["pushAgentBranch", (m: Store) => m.pushAgentBranch("s1")],
    ["pullAgentBranch", (m: Store) => m.pullAgentBranch("s1")],
    ["detachPullRequest", (m: Store) => m.detachPullRequest("s1", prKey)],
    ["hidePullRequest", (m: Store) => m.hidePullRequest("s1", prKey)],
    ["showPullRequest", (m: Store) => m.showPullRequest("s1", prKey)],
    ["setPullRequestSort", (m: Store) => m.setPullRequestSort("s1", "manual")],
    ["movePullRequest", (m: Store) => m.movePullRequest("s1", prKey, "up")],
    ["reorderPullRequests", (m: Store) => m.reorderPullRequests("s1", [prKey])],
    ["reorderAgents", (m: Store) => m.reorderAgents(["s1"])],
    ["reorderTerminals", (m: Store) => m.reorderTerminals([])],
    ["placeTerminalsInList", (m: Store) => m.placeTerminalsInList({ "st-1": null })],
    ["reorderTabs", (m: Store) => m.reorderTabs("s1", ["t1"])],
    ["reorderTerminalRow", (m: Store) => m.reorderTerminalRow("trow-1", ["st-1"])],
    ["makeTabFirst", (m: Store) => m.makeTabFirst("s1", "t1")],
    ["startDormantTab", (m: Store) => m.startDormantTab("s1", "t1")],
    ["rerunStartupCommand", (m: Store) => m.rerunStartupCommand("s1")],
    ["recreateWorkingCopy", (m: Store) => m.recreateWorkingCopy("s1", false)],
  ] as const

  it.each(
    actions.flatMap(([name, act]) =>
      (
        [
          ["unreadable", 400, "invalid"],
          ["in the way", 409, "in-the-way"],
          ["refused", 422, "refused"],
          ["not saved", 500, "failed"],
        ] as const
      ).map(([why, status, reason]) => [name, why, act, status, reason] as const),
    ),
  )("%s tells dux's sentence once when %s", async (_, __, act, status, reason) => {
    const mod = await loadStore()
    actionFails = true
    actionStatus = status
    actionReason = reason
    const sentence = ["The pull request ", { name: "#12", quoted: false }, " is in the way."]
    actionData = { message: "The pull request #12 is in the way.", segments: sentence }
    await act(mod)
    await settle()
    expect(alerts).toEqual([
      { tone: "error", text: "The pull request #12 is in the way.", id: undefined },
    ])
    // dux's sentence with a name is drawn with its chip, never as plain text.
    expect(typeof vi.mocked(toast.error).mock.calls[0][0]).toBe("object")
  })
})
