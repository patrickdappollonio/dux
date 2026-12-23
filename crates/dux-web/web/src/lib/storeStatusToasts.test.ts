import { createElement, Fragment, type ReactElement } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

// Loaded once at collection, where no test timeout applies and, with no window
// stubbed yet, the store boots nothing. Its first load is by far the slowest
// step in the file; left to the first test, a busy machine pushes that test
// past its timeout. Every test still imports its own fresh instance after
// `vi.resetModules`.
import "./store"

import { BUSY_TOAST_MAX_MS } from "./notify"
import { renderProse, type Prose } from "./prose"
import { duxAnswer } from "@/test/duxAnswer"
import { FakeWebSocket } from "@/test/fakeWebSocket"

// Mock sonner before importing the store so the store's top-level
// `import { toast } from "sonner"` picks up our spies.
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

// Mirror the store test harness: the module reads location/localStorage,
// registers listeners, and boots at import. Stub the minimum so the store
// settles before each test.

// The info-toast auto-clear window is config-driven (`status_clear_seconds` in
// the bootstrap document). Tests flip this before loading the store with a
// bootstrap to assert the computed duration.
let statusClearSeconds = 6
// What dux answers a session PATCH with in the provider tests below.
let sessionPatchAnswer: Response | null = null

const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
  if (String(url).includes("/api/v1/auth/status")) {
    return new Response(
      JSON.stringify({ password_set: false, required_here: false, signed_in: false }),
      { status: 200, headers: { "content-type": "application/json" } },
    )
  }
  const u = String(url)
  if (u.includes("/api/v1/sessions/") && init?.method === "PATCH") {
    if (sessionPatchAnswer !== null) return sessionPatchAnswer
  }
  if (u.includes("/api/v1/bootstrap")) {
    return {
      status: 200,
      ok: true,
      json: async () => ({
        available_providers: [],
        macros: [],
        welcome_tips: [],
        dux_version: "development",
        randomize_agent_names_by_default: false,
        gh_available: false,
        pr_banner_position: "top",
        agent_scrollback_lines: 10000,
        show_changes_pane: true,
        always_show_tab_strip: false,
        global_env: {},
        status_clear_seconds: statusClearSeconds,
      }),
      text: async () => "",
      headers: { get: () => null },
    } as unknown as Response
  }
  return {
    status: 200,
    ok: true,
    json: async () => ({}),
    text: async () => "{}",
    headers: { get: () => null },
  } as unknown as Response
})

beforeEach(() => {
  vi.clearAllMocks()
  statusClearSeconds = 6
  sessionPatchAnswer = null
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

// Load and wait for the bootstrap document to land too, so `status_clear_seconds`
// is available to the duration computation.
async function loadStoreWithBootstrap() {
  const mod = await import("./store")
  await vi.waitFor(() => {
    expect(mod.getSnapshot().booted).toBe(true)
    expect(mod.getSnapshot().bootstrap).not.toBeNull()
  })
  return mod
}

// Drive a `status` / `status_cleared` frame through the events socket exactly as
// the server pushes it on `/ws/events`. `key` is omitted from the frame when
// null/undefined (the anonymous
// slot), mirroring the server's `skip_serializing_if = None`.
type StoreModule = typeof import("./store")
function status(
  mod: StoreModule,
  key: string | null | undefined,
  tone: string,
  message: string,
  sticky?: boolean,
) {
  // `sticky` is omitted from the frame unless a test asks for it, which is the
  // COMPATIBILITY shape rather than the current server's: `WireStatus.sticky`
  // carries `#[serde(default)]`, so a current server sends the field on every
  // frame. A frame without one comes from a server that predates it, and the
  // absent-`sticky` test below is what pins that reading.
  const extra = sticky === undefined ? {} : { sticky }
  mod.eventsSocket.onEvent(
    key == null
      ? { event: "status", tone, message, ...extra }
      : { event: "status", key, tone, message, ...extra },
  )
}
function statusCleared(mod: StoreModule, key: string | null | undefined) {
  mod.eventsSocket.onEvent(
    key == null ? { event: "status_cleared" } : { event: "status_cleared", key },
  )
}

describe("engine status → sonner toast routing", () => {
  it("busy then success reuses the same toast id and dismisses on clear", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")

    // Busy arrives first, and should fire toast.loading capped by the leak guard,
    // never at Infinity (a dropped socket would otherwise strand the spinner).
    status(mod, "pull", "busy", "Pulling…")
    expect(toast.loading).toHaveBeenCalledWith("Pulling…", {
      id: "pull",
      duration: BUSY_TOAST_MAX_MS,
      description: expect.anything(),
    })

    status(mod, "pull", "info", "Pulled.")
    expect(toast.success).toHaveBeenCalledWith("Pulled.", {
      id: "pull",
      duration: 6000,
      description: expect.anything(),
    })

    statusCleared(mod, "pull")
    expect(toast.dismiss).toHaveBeenCalledWith("pull")
  })

  it("error status auto-dismisses, on the longest final window", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")

    status(mod, "push", "error", "Push failed.")
    expect(toast.error).toHaveBeenCalledWith("Push failed.", {
      id: "push",
      duration: 24000,
      description: expect.anything(),
    })
  })

  it("warning status auto-dismisses, between the info and error windows", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")

    status(mod, "warn-key", "warning", "Careful!")
    expect(toast.warning).toHaveBeenCalledWith("Careful!", {
      id: "warn-key",
      duration: 18000,
      description: expect.anything(),
    })
  })

  it("unkeyed (anonymous) status uses the stable anonymous-slot id", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")

    status(mod, null, "info", "All good.")
    expect(toast.success).toHaveBeenCalledWith("All good.", {
      id: "dux-anon-status",
      duration: 6000,
      description: expect.anything(),
    })
  })

  it("anonymous clear dismisses the anonymous slot toast", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")

    status(mod, null, "busy", "Uploading…")
    expect(toast.loading).toHaveBeenCalledWith("Uploading…", {
      id: "dux-anon-status",
      duration: BUSY_TOAST_MAX_MS,
      description: expect.anything(),
    })

    statusCleared(mod, null)
    expect(toast.dismiss).toHaveBeenCalledWith("dux-anon-status")
  })

  it("empty message is dropped, no toast fired", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")

    status(mod, "k", "info", "")
    expect(toast.success).not.toHaveBeenCalled()
    expect(toast.loading).not.toHaveBeenCalled()
  })

  it("status does NOT update a statusLine field, toasts are the sole web surface", async () => {
    const mod = await loadStore()

    status(mod, "sl-key", "info", "Status bar message.")
    expect(mod.getSnapshot()).not.toHaveProperty("statusLine")
  })

  it("an anonymous (no-key) status uses the stable anonymous-slot id", async () => {
    // The engine's CommitChanges emits an anonymous Info status (no key); it now
    // arrives as a `status` event over `/ws/events` and lands on the stable
    // anonymous-slot id.
    const mod = await loadStore()
    const { toast } = await import("sonner")

    status(mod, undefined, "info", "Changes committed successfully.")
    expect(toast.success).toHaveBeenCalledWith("Changes committed successfully.", {
      id: "dux-anon-status",
      duration: 6000,
      description: expect.anything(),
    })
  })

  it("info-toast duration honors a custom status_clear_seconds", async () => {
    statusClearSeconds = 10
    const mod = await loadStoreWithBootstrap()
    const { toast } = await import("sonner")

    status(mod, "k", "info", "Done.")
    expect(toast.success).toHaveBeenCalledWith("Done.", {
      id: "k",
      duration: 10000,
      description: expect.anything(),
    })
  })

  it("status_clear_seconds of 0 makes every final toast sticky (Infinity)", async () => {
    statusClearSeconds = 0
    const mod = await loadStoreWithBootstrap()
    const { toast } = await import("sonner")

    status(mod, "k", "info", "Sticky info.")
    expect(toast.success).toHaveBeenCalledWith("Sticky info.", {
      id: "k",
      duration: Infinity,
      description: expect.anything(),
    })
    status(mod, "k2", "error", "Sticky error.")
    expect(toast.error).toHaveBeenCalledWith("Sticky error.", {
      id: "k2",
      duration: Infinity,
      description: expect.anything(),
    })
  })

  it("status_clear_seconds of 0 still caps a busy toast at the leak guard", async () => {
    // The opt-out covers final states only. A busy is not a final: leaving it
    // immortal is the stranded-spinner bug, so the guard always applies.
    statusClearSeconds = 0
    const mod = await loadStoreWithBootstrap()
    const { toast } = await import("sonner")

    status(mod, "k", "busy", "Working…")
    expect(toast.loading).toHaveBeenCalledWith("Working…", {
      id: "k",
      duration: BUSY_TOAST_MAX_MS,
      description: expect.anything(),
    })
  })

  it("scales the warning and error windows off a custom status_clear_seconds", async () => {
    statusClearSeconds = 10
    const mod = await loadStoreWithBootstrap()
    const { toast } = await import("sonner")

    status(mod, "w", "warning", "Careful.")
    expect(toast.warning).toHaveBeenCalledWith("Careful.", {
      id: "w",
      duration: 30000,
      description: expect.anything(),
    })
    status(mod, "e", "error", "Broken.")
    expect(toast.error).toHaveBeenCalledWith("Broken.", {
      id: "e",
      duration: 40000,
      description: expect.anything(),
    })
  })

  it("no status tone ever produces a toast that lives forever by default", async () => {
    // The user-visible contract: with the default window every tone, including
    // busy, error and an unknown tone the server might add later, dismisses.
    const mod = await loadStore()
    const { toast } = await import("sonner")
    const fired = [toast.success, toast.error, toast.warning, toast.loading]

    for (const tone of ["info", "success", "warning", "error", "busy", "mystery"]) {
      status(mod, `t-${tone}`, tone, `message for ${tone}`)
    }
    const durations = fired.flatMap((fn) =>
      vi.mocked(fn).mock.calls.map((call) => (call[1] as { duration: number }).duration),
    )
    expect(durations.length).toBeGreaterThan(0)
    for (const d of durations) expect(d).toBeLessThan(Infinity)
  })

  // sonner never auto-closes a `loading` toast: its close timer bails on
  // `toast.type === 'loading'`, so the duration handed to `toast.loading` is
  // inert (pinned in components/ui/sonner.test.tsx). The store therefore owns
  // the busy dismissal itself, and these are the tests for that timer.
  describe("busy toast leak guard", () => {
    afterEach(() => {
      vi.useRealTimers()
    })

    it("dismisses a busy toast whose final never arrives", async () => {
      const mod = await loadStore()
      const { toast } = await import("sonner")
      vi.useFakeTimers()

      status(mod, "pull", "busy", "Pulling…")
      vi.advanceTimersByTime(BUSY_TOAST_MAX_MS - 1)
      expect(toast.warning).not.toHaveBeenCalled()
      vi.advanceTimersByTime(1)
      // Replaced by a warning on the same key, never dismissed: a spinner that
      // simply leaves the screen reads as "the operation finished", which is
      // the one thing the guard does not know.
      expect(toast.dismiss).not.toHaveBeenCalled()
      expect(toast.warning).toHaveBeenCalledWith(
        expect.stringContaining("Pulling…"),
        expect.objectContaining({ id: "pull" }),
      )
    })

    it("cancels the guard once the keyed final replaces the spinner", async () => {
      // The final already owns the toast and carries its own window; letting a
      // stale guard fire would yank a success or error off the screen early.
      const mod = await loadStore()
      const { toast } = await import("sonner")
      vi.useFakeTimers()

      status(mod, "pull", "busy", "Pulling…")
      status(mod, "pull", "error", "Pull failed.")
      vi.advanceTimersByTime(BUSY_TOAST_MAX_MS * 2)
      expect(toast.dismiss).not.toHaveBeenCalled()
    })

    it("cancels the guard when an explicit clear dismisses the toast", async () => {
      const mod = await loadStore()
      const { toast } = await import("sonner")
      vi.useFakeTimers()

      status(mod, "pull", "busy", "Pulling…")
      statusCleared(mod, "pull")
      expect(toast.dismiss).toHaveBeenCalledTimes(1)
      vi.advanceTimersByTime(BUSY_TOAST_MAX_MS * 2)
      // Still just the explicit clear: the guard did not fire a second dismiss.
      expect(toast.dismiss).toHaveBeenCalledTimes(1)
    })

    it("restarts the guard for a fresh busy on the same key", async () => {
      // A retry re-uses the key. The first busy's guard must not survive to
      // kill the second spinner mid-operation.
      const mod = await loadStore()
      const { toast } = await import("sonner")
      vi.useFakeTimers()

      status(mod, "pull", "busy", "Pulling…")
      vi.advanceTimersByTime(BUSY_TOAST_MAX_MS - 1000)
      status(mod, "pull", "busy", "Pulling, still…")
      vi.advanceTimersByTime(1000)
      expect(toast.warning).not.toHaveBeenCalled()
      vi.advanceTimersByTime(BUSY_TOAST_MAX_MS - 1000)
      expect(toast.warning).toHaveBeenCalledWith(
        expect.stringContaining("Pulling, still…"),
        expect.objectContaining({ id: "pull" }),
      )
    })

    it("guards the anonymous busy slot too", async () => {
      const mod = await loadStore()
      const { toast } = await import("sonner")
      vi.useFakeTimers()

      status(mod, null, "busy", "Uploading…")
      vi.advanceTimersByTime(BUSY_TOAST_MAX_MS)
      expect(toast.warning).toHaveBeenCalledWith(
        expect.stringContaining("Uploading…"),
        expect.objectContaining({ id: "dux-anon-status" }),
      )
    })

    it("arms no guard for a final tone, which sonner already retires on its own", async () => {
      const mod = await loadStore()
      const { toast } = await import("sonner")
      vi.useFakeTimers()

      status(mod, "k", "info", "Done.")
      status(mod, "k2", "warning", "Careful.")
      vi.advanceTimersByTime(BUSY_TOAST_MAX_MS * 2)
      expect(toast.dismiss).not.toHaveBeenCalled()
    })
  })

  it("uses the 6s default window for info toasts when status_clear_seconds is the default", async () => {
    // The `?? 6` fallback covers both the pre-load (null bootstrap) window and a
    // config whose status_clear_seconds is the default 6, either way, 6000ms.
    const mod = await loadStore()
    const { toast } = await import("sonner")

    status(mod, "k", "info", "Default window.")
    expect(toast.success).toHaveBeenCalledWith("Default window.", {
      id: "k",
      duration: 6000,
      description: expect.anything(),
    })
  })

  it("a keyed busy is dismissed by its matching-key async final", async () => {
    // The async worktree-removal delete emits a `delete:{id}` busy whose final
    // arrives later keyed identically. Both ride `status` events; the busy adopts
    // the key as its sonner id so the final replaces it in place (otherwise the
    // spinner strands on the anonymous slot).
    const mod = await loadStore()
    const { toast } = await import("sonner")

    status(mod, "delete:s1", "busy", 'Removing worktree for agent "x"…')
    expect(toast.loading).toHaveBeenCalledWith('Removing worktree for agent "x"…', {
      id: "delete:s1",
      duration: BUSY_TOAST_MAX_MS,
      description: expect.anything(),
    })

    status(mod, "delete:s1", "info", "Agent and worktree removed.")
    expect(toast.success).toHaveBeenCalledWith("Agent and worktree removed.", {
      id: "delete:s1",
      duration: 6000,
      description: expect.anything(),
    })
  })
})

// The standalone editor tab (`#/editor/agent/<id>`) is deliberately quiet: it
// renders only statuses addressed to its own connection, never the workspace
// broadcasts. Boot the store on a standalone hash so `state.standaloneEditor` is
// true from the first frame, then push scoped frames through the same arm.
describe("the standalone editor tab", () => {
  function bootStandalone() {
    vi.stubGlobal("location", {
      host: "localhost:0",
      hash: "#/editor/agent/s1",
    })
  }

  function scopedStatus(
    mod: StoreModule,
    key: string,
    tone: string,
    message: string,
    scope: unknown,
  ) {
    mod.eventsSocket.onEvent({
      event: "status",
      key,
      tone,
      message,
      scope,
    } as Parameters<typeof mod.eventsSocket.onEvent>[0])
  }

  it("drops a workspace broadcast", async () => {
    bootStandalone()
    const mod = await loadStore()
    const { toast } = await import("sonner")
    expect(mod.getSnapshot().standaloneEditor).toBe(true)

    scopedStatus(mod, "pull", "warning", "Agent exited.", "all")
    expect(toast.warning).not.toHaveBeenCalled()
  })

  it("renders a status addressed to this connection", async () => {
    bootStandalone()
    const mod = await loadStore()
    const { toast } = await import("sonner")

    scopedStatus(mod, "save", "info", "Saved.", { connection: "c1" })
    expect(toast.success).toHaveBeenCalledWith("Saved.", {
      id: "save",
      duration: 6000,
      description: expect.anything(),
    })
  })

  it("still dismisses on status_cleared, which is unconditional", async () => {
    bootStandalone()
    const mod = await loadStore()
    const { toast } = await import("sonner")

    statusCleared(mod, "pull")
    expect(toast.dismiss).toHaveBeenCalledWith("pull")
  })

  it("leaves the workspace tab showing broadcasts", async () => {
    // Same frame, ordinary surface: the gate is surface-scoped, not global.
    const mod = await loadStore()
    const { toast } = await import("sonner")
    expect(mod.getSnapshot().standaloneEditor).toBe(false)

    scopedStatus(mod, "pull", "warning", "Agent exited.", "all")
    expect(toast.warning).toHaveBeenCalledWith("Agent exited.", {
      id: "pull",
      duration: 18000,
      description: expect.anything(),
    })
  })
})

describe("an engine status that says it waits for the user", () => {
  it("is pinned when the frame carries sticky", async () => {
    const mod = await loadStoreWithBootstrap()
    const { toast } = await import("sonner")

    status(mod, "half-done", "warning", "Half of it landed.", true)
    expect(toast.warning).toHaveBeenCalledWith("Half of it landed.", {
      id: "half-done",
      duration: Infinity,
      description: expect.anything(),
    })
  })

  it("is NOT pinned when the frame says so explicitly", async () => {
    const mod = await loadStoreWithBootstrap()
    const { toast } = await import("sonner")

    status(mod, "ordinary", "warning", "Careful.", false)
    expect(toast.warning).toHaveBeenCalledWith("Careful.", {
      id: "ordinary",
      duration: 18000,
      description: expect.anything(),
    })
  })

  it("is NOT pinned when the field is absent, which is what an older server sends", async () => {
    // The field is new. Every status from a server that predates it arrives
    // without one, and an absent flag must read as false rather than as
    // "unknown, better keep it on screen".
    const mod = await loadStoreWithBootstrap()
    const { toast } = await import("sonner")

    status(mod, "ordinary", "error", "Broken.")
    expect(toast.error).toHaveBeenCalledWith("Broken.", {
      id: "ordinary",
      duration: 24000,
      description: expect.anything(),
    })
  })
})

describe("an engine status that names things", () => {
  // The frame `crates/dux-web/src/server.rs` sends for the checkout
  // confirmation: the plain sentence the terminal UI prints, and the parts it
  // was built from.
  const frame = {
    event: "status",
    key: "op-9",
    tone: "info",
    message: 'Checked out "main" for project "app".',
    segments: [
      "Checked out ",
      { name: "main", quoted: true },
      " for project ",
      { name: "app", quoted: true },
      ".",
    ],
  }

  it("reaches the toast with every name drawn as a chip", async () => {
    const mod = await loadStoreWithBootstrap()
    const { toast } = await import("sonner")

    mod.eventsSocket.onEvent(frame)
    expect(toast.success).toHaveBeenCalledTimes(1)
    const [body, options] = vi.mocked(toast.success).mock.calls[0]
    expect(options).toEqual({ id: "op-9", duration: 6000, description: expect.anything() })
    expect(typeof body).not.toBe("string")
    const html = renderToStaticMarkup(body as ReactElement)
    expect(html).toContain('<code data-slot="inline-code"')
    expect(html).toMatch(/>main<\/code>/)
    expect(html).toMatch(/>app<\/code>/)
    expect(html).not.toContain("&quot;main&quot;")
  })

  it("falls back to the plain sentence when the parts do not spell it", async () => {
    const mod = await loadStoreWithBootstrap()
    const { toast } = await import("sonner")

    mod.eventsSocket.onEvent({ ...frame, segments: ["something else"] })
    expect(toast.success).toHaveBeenCalledWith(frame.message, {
      id: "op-9",
      duration: 6000,
      description: expect.anything(),
    })
  })
})

describe("a refusal dux answers", () => {
  it("hands the dialog dux's sentence for an agent provider it does not have, with its name as a chip", async () => {
    const mod = await loadStoreWithBootstrap()
    sessionPatchAnswer = duxAnswer(
      400,
      { "x-dux-reason": "invalid", "x-dux-field": "provider" },
      [
        "Provider ",
        { name: "nope", quoted: true },
        " is not configured. Pick one of the configured providers.",
      ],
    )

    const answer = await mod.changeAgentProvider("s1", "nope")
    const { toast } = await import("sonner")
    expect(toast.error).not.toHaveBeenCalled()
    if (answer.kind !== "refused") throw new Error(`expected a refusal, got ${answer.kind}`)
    expect(answer.notice).toBe("error")
    const html = renderToStaticMarkup(
      createElement(Fragment, null, ...renderProse(answer.message as Prose)),
    )
    expect(html).toMatch(/<code data-slot="inline-code"[^>]*>nope<\/code>/)
    expect(html).not.toContain("&quot;nope&quot;")
    expect(html).toContain("is not configured. Pick one of the configured providers.")
  })

  it("tells dux's sentence once for an agent provider change it took without a record", async () => {
    const mod = await loadStoreWithBootstrap()
    const { toast } = await import("sonner")
    sessionPatchAnswer = new Response(
      JSON.stringify({ message: "dux took the provider change, but keeps no record of it." }),
      {
        status: 202,
        headers: {
          "content-type": "application/json",
          "x-dux-accepted": "without-record",
        },
      },
    )

    expect(await mod.changeAgentProvider("s1", "codex")).toEqual({ kind: "went" })
    expect(toast.info).toHaveBeenCalledTimes(1)
    expect(toast.error).not.toHaveBeenCalled()
    const [body] = vi.mocked(toast.info).mock.calls[0]
    expect(String(body)).toContain("dux took the provider change, but keeps no record of it.")
  })

  it("tells dux's sentence once for a tab provider change it took without a record", async () => {
    const mod = await loadStoreWithBootstrap()
    const { toast } = await import("sonner")
    sessionPatchAnswer = new Response(
      JSON.stringify({ message: "dux took the tab's provider change, but keeps no record of it." }),
      {
        status: 202,
        headers: {
          "content-type": "application/json",
          "x-dux-accepted": "without-record",
        },
      },
    )

    expect(await mod.retargetTab("s1", "b2", "codex")).toBe(true)
    expect(toast.info).toHaveBeenCalledTimes(1)
    expect(toast.error).not.toHaveBeenCalled()
    const [body] = vi.mocked(toast.info).mock.calls[0]
    expect(String(body)).toContain("dux took the tab's provider change, but keeps no record of it.")
  })

  it("tells dux's sentence once when dux did not answer a tab provider change", async () => {
    const mod = await loadStoreWithBootstrap()
    const { toast } = await import("sonner")
    sessionPatchAnswer = duxAnswer(
      503,
      { "x-dux-reason": "no-answer", "x-dux-field": "provider" },
      ["The engine did not answer the request to change the tab's provider. It may already be changed, so look at the tab before trying again."],
    )

    expect(await mod.retargetTab("s1", "b2", "codex")).toBe(false)
    expect(toast.error).toHaveBeenCalledTimes(1)
    const [body] = vi.mocked(toast.error).mock.calls[0]
    const html =
      typeof body === "string" ? body : renderToStaticMarkup(body as ReactElement)
    expect(html).toContain("The engine did not answer the request to change the tab&#x27;s provider.")
  })

  it("tells dux's sentence once when a tab provider change never reached the engine", async () => {
    const mod = await loadStoreWithBootstrap()
    const { toast } = await import("sonner")
    sessionPatchAnswer = duxAnswer(
      503,
      { "x-dux-reason": "not-sent", "x-dux-field": "provider" },
      ["dux could not hand the request to its engine, so nothing was changed. Restart dux, then try again."],
    )

    expect(await mod.retargetTab("s1", "b2", "codex")).toBe(false)
    expect(toast.error).toHaveBeenCalledTimes(1)
    const [body] = vi.mocked(toast.error).mock.calls[0]
    const html =
      typeof body === "string" ? body : renderToStaticMarkup(body as ReactElement)
    expect(html).toContain("dux could not hand the request to its engine, so nothing was changed.")
  })

  it("tells dux's sentence once when a tab provider change is unreadable", async () => {
    const mod = await loadStoreWithBootstrap()
    const { toast } = await import("sonner")
    sessionPatchAnswer = duxAnswer(
      400,
      { "x-dux-reason": "invalid", "x-dux-field": "provider" },
      [
        "Provider ",
        { name: "nope", quoted: true },
        " is not configured. Pick one of the configured providers.",
      ],
    )

    expect(await mod.retargetTab("s1", "b2", "nope")).toBe(false)
    expect(toast.error).toHaveBeenCalledTimes(1)
    const [body] = vi.mocked(toast.error).mock.calls[0]
    const html =
      typeof body === "string" ? body : renderToStaticMarkup(body as ReactElement)
    expect(html).toMatch(/<code data-slot="inline-code"[^>]*>nope<\/code>/)
  })

  it("tells dux's refusal of an auto-reopen change with its names as chips, once", async () => {
    const mod = await loadStoreWithBootstrap()
    const { toast } = await import("sonner")
    sessionPatchAnswer = duxAnswer(
      400,
      { "x-dux-reason": "invalid", "x-dux-field": "auto_reopen" },
      ["Auto-reopen for ", { name: "fix-login", quoted: true }, " could not be changed."],
    )

    mod.toggleSessionAutoReopen("s1", true)
    await vi.waitFor(() => expect(toast.error).toHaveBeenCalledTimes(1))
    const [body] = vi.mocked(toast.error).mock.calls[0]
    const html =
      typeof body === "string" ? body : renderToStaticMarkup(body as ReactElement)
    expect(html).toMatch(/<code data-slot="inline-code"[^>]*>fix-login<\/code>/)
    expect(html).not.toContain("&quot;fix-login&quot;")
  })
})

describe("a create that asks for a review copy", () => {
  const askFor = (request: string) => ({
    kind: "review_copy",
    request,
    warned: "diverged:pr-head-review",
    warning: [
      "Branch ",
      { name: "pr-head", quoted: true },
      " has diverged. Pushes would land on ",
      { name: "pr-head-review", quoted: true },
      ".",
    ],
  })
  const ask = askFor("")
  const refusal = (request: string, key = "op-3") => ({
    event: "status",
    key,
    tone: "error",
    message: 'Branch "pr-head" has diverged. Pushes would land on "pr-head-review".',
    ask: askFor(request),
    scope: { connection: "c1" },
  })

  function createBodies() {
    return fetchMock.mock.calls
      .filter(([url]) => String(url).endsWith("/api/v1/sessions"))
      .map(([, init]) => JSON.parse(String((init as RequestInit).body)))
  }

  it("reopens the dialog with the typed values and asks again with the agreement", async () => {
    const mod = await loadStoreWithBootstrap()
    const { toast } = await import("sonner")

    mod.openCreateAgentFromPr("p1")
    mod.setCreateAgentPrInput("#42")
    mod.setCreateAgentDraft("my-review")
    mod.submitNameDialog("my-review")
    // The form closes once dux took the create.
    await vi.waitFor(() => expect(mod.getSnapshot().createAgentTarget).toBeNull())

    const [first] = createBodies()
    mod.eventsSocket.onEvent(refusal(first.ask_id))
    // The same refusal replayed (a reconnect) does not stack a toast over the
    // dialog that is asking.
    mod.eventsSocket.onEvent({ ...refusal(first.ask_id), ask: undefined })
    const reopened = mod.getSnapshot()
    expect(toast.error).not.toHaveBeenCalled()
    expect(reopened.createAgentTarget).toEqual({ kind: "pr", projectId: "p1" })
    expect(reopened.createAgentPrInput).toBe("#42")
    expect(reopened.createAgentDraft).toBe("my-review")
    expect(reopened.createAgentReviewCopy).toEqual({
      warned: "diverged:pr-head-review",
      warning: ask.warning,
      agreed: false,
    })

    // Unticked, submitting sends nothing more.
    mod.submitNameDialog("my-review")
    expect(createBodies()).toHaveLength(1)

    mod.setCreateAgentReviewCopyAgreed(true)
    mod.submitNameDialog("my-review")
    expect(createBodies()[1]).toMatchObject({
      kind: "from_pr",
      project_id: "p1",
      pr: "#42",
      name: "my-review",
      review_copy: true,
      review_copy_warned: "diverged:pr-head-review",
    })
  })

  it("is an ordinary error toast when this tab asked for no pull request create", async () => {
    const mod = await loadStoreWithBootstrap()
    const { toast } = await import("sonner")

    mod.eventsSocket.onEvent(refusal("pr-never-sent"))
    expect(toast.error).toHaveBeenCalledTimes(1)
    expect(mod.getSnapshot().createAgentTarget).toBeNull()
  })

  it("puts a question back to the submission it answers, not the latest one", async () => {
    const mod = await loadStoreWithBootstrap()

    mod.openCreateAgentFromPr("p1")
    mod.setCreateAgentPrInput("#41")
    mod.setCreateAgentDraft("first")
    mod.submitNameDialog("first")
    mod.openCreateAgentFromPr("p1")
    mod.setCreateAgentPrInput("#42")
    mod.setCreateAgentDraft("second")
    mod.submitNameDialog("second")
    const [a, b] = createBodies()

    mod.eventsSocket.onEvent(refusal(a.ask_id))
    const reopened = mod.getSnapshot()
    expect(reopened.createAgentPrInput).toBe("#41")
    expect(reopened.createAgentDraft).toBe("first")

    // The other one is still waiting for its own.
    mod.setCreateAgentReviewCopyAgreed(true)
    mod.eventsSocket.onEvent(refusal(b.ask_id, "op-4"))
    expect(mod.getSnapshot().createAgentPrInput).toBe("#42")
  })

  it("leaves another surface's refusal as a toast and keeps waiting for its own", async () => {
    const mod = await loadStoreWithBootstrap()
    const { toast } = await import("sonner")

    mod.openCreateAgentFromPr("p1")
    mod.setCreateAgentPrInput("#42")
    mod.setCreateAgentDraft("my-review")
    mod.submitNameDialog("my-review")
    await vi.waitFor(() => expect(mod.getSnapshot().createAgentTarget).toBeNull())

    // The command line's create, or the terminal UI's, reaches every page.
    mod.eventsSocket.onEvent({ ...refusal("elsewhere", "op-9"), scope: "all" })
    expect(toast.error).toHaveBeenCalledTimes(1)
    expect(mod.getSnapshot().createAgentTarget).toBeNull()

    // An unrelated failure of this connection does not end the wait either.
    mod.eventsSocket.onEvent({
      event: "status",
      key: "op-10",
      tone: "error",
      message: "Could not rename.",
      scope: { connection: "c1" },
    })
    expect(mod.getSnapshot().createAgentReviewCopy).toBeNull()
    mod.eventsSocket.onEvent(refusal(createBodies()[0].ask_id))
    expect(mod.getSnapshot().createAgentTarget).toEqual({ kind: "pr", projectId: "p1" })
    expect(mod.getSnapshot().createAgentReviewCopy).not.toBeNull()
  })

  it("forgets only the oldest question once 20 are remembered, so the others are not asked twice", async () => {
    const mod = await loadStoreWithBootstrap()
    const { toast } = await import("sonner")

    for (let n = 1; n <= 21; n += 1) {
      mod.openCreateAgentFromPr("p1")
      mod.setCreateAgentPrInput(`#${n}`)
      mod.setCreateAgentDraft(`review-${n}`)
      mod.submitNameDialog(`review-${n}`)
      await vi.waitFor(() => expect(createBodies()).toHaveLength(n))
    }
    createBodies().forEach((body, i) => {
      mod.eventsSocket.onEvent(refusal(body.ask_id, `op-${i + 1}`))
    })
    expect(mod.getSnapshot().createAgentReviewCopy).not.toBeNull()

    // A replay of a question still remembered is not a toast over the dialog.
    mod.eventsSocket.onEvent({ ...refusal("", "op-2"), ask: undefined })
    expect(toast.error).not.toHaveBeenCalled()
    // The oldest was forgotten, so its replay is an ordinary error toast.
    mod.eventsSocket.onEvent({ ...refusal("", "op-1"), ask: undefined })
    expect(toast.error).toHaveBeenCalledTimes(1)
  })
})

describe("a change whose body this browser could not put together", () => {
  const UNBUILT =
    "This browser could not put the request together, so it was not sent and nothing changed. Reload the page, then try again."
  const unwritable = {
    toJSON() {
      throw new Error("could not write")
    },
  }

  it.each([
    ["the provider change", (m: StoreModule) => m.changeAgentProvider("s1", unwritable as never)],
    ["the base branch change", (m: StoreModule) => m.changeBaseBranch("p1", unwritable as never)],
  ] as const)("%s tells the dialog it was not sent, that nothing changed, and to reload", async (_, act) => {
    const mod = await loadStore()
    const answer = await act(mod)
    expect(answer).toMatchObject({ kind: "refused", notice: "error" })
    expect(proseOrText(answer.kind === "refused" ? answer.message : null)).toBe(UNBUILT)
  })
})

function proseOrText(message: unknown): string {
  return typeof message === "string" ? message : renderToStaticMarkup(createElement(Fragment, null, renderProse(message as Prose)))
}

// The server replays the statuses of the last moments to a page as it
// connects, right after `connected` and before anything else; a page opened
// just after several operations finished hears them all at once.
describe("the statuses a page hears as it first connects", () => {
  const toastText = (call: unknown[]) => String(call[0])

  it("shows warnings and errors as they are and folds the successes into one line", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")
    mod.eventsSocket.onEvent({ event: "connected", id: "c1" })
    status(mod, "stop-a", "info", "Agent a shut down.")
    status(mod, "reload", "info", "Configuration reloaded.")
    status(mod, "pull-b", "busy", "Pulling b…")
    status(mod, "pull-b", "info", "Pulled b.")
    status(mod, "refresh", "warning", "Could not refresh demo-api.")
    status(mod, "pull-c", "error", "Pull failed.")

    mod.eventsSocket.onEvent({ event: "session.changes" })
    // A busy whose final is folded is taken away, not left spinning; sonner
    // would drop a toast raised on an id it was just told to dismiss.
    expect(vi.mocked(toast.dismiss).mock.calls).toEqual([["pull-b"]])
    expect(vi.mocked(toast.success).mock.calls.map(toastText)).toEqual([
      "3 operations finished successfully just before this page opened.",
    ])
    expect(vi.mocked(toast.warning).mock.calls.map(toastText)).toEqual(["Could not refresh demo-api."])
    expect(vi.mocked(toast.error).mock.calls.map(toastText)).toEqual(["Pull failed."])
    // The newest toast is in front, so the line about the successes goes first.
    const order = (fn: unknown) => vi.mocked(fn as () => void).mock.invocationCallOrder[0]
    expect(order(toast.success)).toBeLessThan(order(toast.warning))
    expect(order(toast.warning)).toBeLessThan(order(toast.error))

    status(mod, "later", "info", "Agent d shut down.")
    expect(vi.mocked(toast.success).mock.calls.map(toastText).at(-1)).toBe("Agent d shut down.")
  })

  it("shows one success as it is", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")
    mod.eventsSocket.onEvent({ event: "connected", id: "c1" })
    status(mod, "reload", "info", "Configuration reloaded.")
    mod.eventsSocket.onEvent({ event: "session.changes" })
    expect(toast.success).toHaveBeenCalledTimes(1)
    expect(toast.success).toHaveBeenCalledWith("Configuration reloaded.", expect.objectContaining({ id: "reload" }))
  })

  it("raises a warning on an id no folded success has just dismissed", async () => {
    // Statuses with no key share one toast id. A folded success that dismissed
    // that id would have sonner drop the warning raised on it right after.
    const mod = await loadStore()
    const { toast } = await import("sonner")
    mod.eventsSocket.onEvent({ event: "connected", id: "c1" })
    status(mod, null, "busy", "Refreshing demo-api…")
    status(mod, null, "info", "Agent a shut down.")
    status(mod, null, "info", "Configuration reloaded.")
    status(mod, null, "warning", "Could not refresh demo-api.")

    mod.eventsSocket.onEvent({ event: "session.changes" })
    expect(vi.mocked(toast.warning).mock.calls.map(toastText)).toEqual(["Could not refresh demo-api."])
    const warningId = (vi.mocked(toast.warning).mock.calls[0]?.[1] as { id: string }).id
    expect(vi.mocked(toast.dismiss).mock.calls.map((c) => c[0])).not.toContain(warningId)
  })

  it("ends the fold on its timer when no other frame arrives", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")
    vi.useFakeTimers()
    mod.eventsSocket.onEvent({ event: "connected", id: "c1" })
    status(mod, "stop-a", "info", "Agent a shut down.")
    status(mod, "reload", "info", "Configuration reloaded.")
    status(mod, "pull-c", "error", "Pull failed.")
    expect(toast.success).not.toHaveBeenCalled()
    expect(toast.error).not.toHaveBeenCalled()

    vi.advanceTimersByTime(1499)
    expect(toast.success).not.toHaveBeenCalled()
    vi.advanceTimersByTime(1)
    expect(vi.mocked(toast.success).mock.calls.map(toastText)).toEqual([
      "2 operations finished successfully just before this page opened.",
    ])
    expect(vi.mocked(toast.error).mock.calls.map(toastText)).toEqual(["Pull failed."])

    // The fold is over: the next success is told as it is.
    status(mod, "later", "info", "Agent d shut down.")
    expect(vi.mocked(toast.success).mock.calls.map(toastText).at(-1)).toBe("Agent d shut down.")
  })

  it("folds nothing on a phone", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")
    vi.stubGlobal("window", { innerWidth: 390, addEventListener: () => {} })
    mod.eventsSocket.onEvent({ event: "connected", id: "c1" })
    status(mod, "stop-a", "info", "Agent a shut down.")
    status(mod, "reload", "info", "Configuration reloaded.")
    expect(vi.mocked(toast.success).mock.calls.map(toastText)).toEqual([
      "Agent a shut down.",
      "Configuration reloaded.",
    ])
  })

  it("folds nothing a reconnect replays, which this page has already shown", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")
    mod.eventsSocket.onEvent({ event: "connected", id: "c1" })
    mod.eventsSocket.onEvent({ event: "session.changes" })
    mod.eventsSocket.onEvent({ event: "connected", id: "c2" })
    status(mod, "stop-a", "info", "Agent a shut down.")
    status(mod, "reload", "info", "Configuration reloaded.")
    expect(vi.mocked(toast.success).mock.calls.map(toastText)).toEqual([
      "Agent a shut down.",
      "Configuration reloaded.",
    ])
  })
})
