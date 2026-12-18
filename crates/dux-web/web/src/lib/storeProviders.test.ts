import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

// Loaded once at collection before window is stubbed so module load cost stays
// off the first test's clock.
import "./store"

const notifySpies = {
  notifySuccess: vi.fn(),
  notifyError: vi.fn(),
  notifyInfo: vi.fn(),
  notifyWarning: vi.fn(),
  notifyStatus: vi.fn(),
  dismissNotification: vi.fn(),
}

vi.mock("./notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./notify")>()
  return {
    ...actual,
    notifySuccess: (...args: unknown[]) => notifySpies.notifySuccess(...args),
    notifyError: (...args: unknown[]) => notifySpies.notifyError(...args),
    notifyInfo: (...args: unknown[]) => notifySpies.notifyInfo(...args),
    notifyWarning: (...args: unknown[]) => notifySpies.notifyWarning(...args),
    notifyStatus: (...args: unknown[]) => notifySpies.notifyStatus(...args),
    dismissNotification: (...args: unknown[]) => notifySpies.dismissNotification(...args),
  }
})

import type { Bootstrap } from "./bootstrapApi"
import type { ProvidersSnapshot, SaveProvidersResult } from "./providersApi"
import { updateProvider } from "@/components/providersDraft"
import { FakeWebSocket } from "@/test/fakeWebSocket"
import { KNOWN_CLIS } from "@/test/knownClis"

let bootstrapProvidersVersion: string | undefined = "v1"
let readSnapshot: ProvidersSnapshot
let failRead: string | null = null
let holdRead: Promise<void> | null = null
let holdPut: Promise<void> | null = null
let putOutcome:
  | { kind: "ok"; response: SaveProvidersResult }
  | { kind: "stale" }
  | { kind: "driven"; message: string; segments?: unknown[] }
  | { kind: "bad"; message: string }
  | { kind: "failed"; message: string; segments: unknown[] }
  | { kind: "half-saved"; message: string; segments: unknown[]; operation: string }
  | { kind: "still-writing"; message: string }
  | { kind: "without-record"; message: string }
  | { kind: "failed-record"; message: string }
  | { kind: "partial-record"; message: string; segments?: unknown[]; operation: string }
let lastPutUrl = ""
let lastPutBody: unknown = null

function sampleSnapshot(version = "v1"): ProvidersSnapshot {
  return {
    default_provider: "claude",
    version,
    clis: KNOWN_CLIS,
    providers: [
      {
        name: "claude",
        built_in: true,
        settings: {
          command: "claude",
          args: [],
          resume_args: ["--continue"],
          resume_wait_timeout_ms: 0,
          install_hint: "npm install -g @anthropic-ai/claude-code",
          forward_scroll: false,
          web_dragdrop_paste: "single_quoted",
          cli: null,
          track_conversations: true,
          track_status: true,
          approval_hook: true,
        },
        shipped: {
          command: "claude",
          args: [],
          resume_args: ["--continue"],
          resume_wait_timeout_ms: 0,
          install_hint: "npm install -g @anthropic-ai/claude-code",
          forward_scroll: false,
          web_dragdrop_paste: "single_quoted",
          cli: null,
          track_conversations: true,
          track_status: true,
          approval_hook: true,
        },
        usage: { is_default: true, projects: [], agents: [], tabs: [] },
      },
      {
        name: "aider",
        built_in: false,
        settings: {
          command: "aider",
          args: ["--watch-files"],
          resume_args: [],
          resume_wait_timeout_ms: 0,
          install_hint: null,
          forward_scroll: false,
          web_dragdrop_paste: "bare",
          cli: null,
          track_conversations: true,
          track_status: true,
          approval_hook: true,
        },
        shipped: null,
        usage: {
          is_default: false,
          projects: [],
          agents: [{ id: "s1", name: "refactor", running: true }],
          tabs: [],
        },
      },
    ],
  }
}

function makeBootstrap(): Bootstrap {
  return {
    available_providers: ["claude", "aider"],
    macros: [],
    ...(bootstrapProvidersVersion === undefined
      ? {}
      : { providers_version: bootstrapProvidersVersion }),
    welcome_tips: [],
    dux_version: "development",
    randomize_agent_names_by_default: false,
    gh_available: false,
    pr_banner_position: "top",
    agent_scrollback_lines: 10000,
    show_changes_pane: true,
    always_show_tab_strip: false,
    global_env: {},
    status_clear_seconds: 6,
  }
}

const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
  const u = String(url)
  if (u.includes("/api/v1/auth/status")) {
    return new Response(
      JSON.stringify({ password_set: false, required_here: false, signed_in: false }),
      { status: 200, headers: { "content-type": "application/json" } },
    )
  }
  if (u.includes("/api/v1/bootstrap")) {
    return new Response(JSON.stringify(makeBootstrap()), {
      status: 200,
      headers: { "content-type": "application/json" },
    })
  }
  if (u.includes("/api/v1/workspace")) {
    return new Response(
      JSON.stringify({
        projects: [],
        sessions: [],
        terminals: [],
        server_now: Date.now(),
      }),
      { status: 200, headers: { "content-type": "application/json" } },
    )
  }
  if (u.includes("/api/v1/providers")) {
    const method = (init?.method ?? "GET").toUpperCase()
    if (method === "GET") {
      if (holdRead) await holdRead
      if (failRead !== null) {
        return new Response(failRead, { status: 500 })
      }
      return new Response(JSON.stringify(readSnapshot), {
        status: 200,
        headers: { "content-type": "application/json" },
      })
    }
    if (method === "PUT") {
      lastPutUrl = u
      lastPutBody = typeof init?.body === "string" ? JSON.parse(init.body) : null
      if (holdPut) await holdPut
      if (putOutcome.kind === "stale") {
        return new Response(
          JSON.stringify({
            error: "changed",
            message: "The provider list changed after this dialog read it.",
          }),
          {
            status: 409,
            headers: {
              "content-type": "application/json",
              "x-dux-reason": "changed",
              "x-dux-subject": "set",
            },
          },
        )
      }
      if (putOutcome.kind === "driven") {
        if (putOutcome.segments !== undefined) {
          return new Response(
            JSON.stringify({
              error: "driven",
              message: putOutcome.message,
              segments: putOutcome.segments,
            }),
            {
              status: 423,
              headers: {
                "content-type": "application/json",
                "x-dux-reason": "driven",
              },
            },
          )
        }
        return new Response(putOutcome.message, {
          status: 423,
          headers: { "x-dux-reason": "driven" },
        })
      }
      if (putOutcome.kind === "bad") {
        return new Response(
          JSON.stringify({ error: "invalid", message: putOutcome.message }),
          {
            status: 400,
            headers: { "content-type": "application/json", "x-dux-reason": "invalid" },
          },
        )
      }
      if (putOutcome.kind === "failed") {
        return new Response(
          JSON.stringify({
            error: "failed",
            message: putOutcome.message,
            segments: putOutcome.segments,
          }),
          {
            status: 500,
            headers: { "content-type": "application/json", "x-dux-reason": "failed" },
          },
        )
      }
      if (putOutcome.kind === "half-saved") {
        return new Response(
          JSON.stringify({
            error: "half-saved",
            message: putOutcome.message,
            segments: putOutcome.segments,
          }),
          {
            status: 500,
            headers: {
              "content-type": "application/json",
              "x-dux-reason": "half-saved",
              "x-dux-operation": putOutcome.operation,
            },
          },
        )
      }
      if (putOutcome.kind === "still-writing") {
        return new Response(
          JSON.stringify({
            id: "op-9",
            state: "running",
            kind: "config.write",
            message: putOutcome.message,
          }),
          {
            status: 202,
            headers: {
              "content-type": "application/json",
              "x-dux-operation": "op-9",
            },
          },
        )
      }
      if (putOutcome.kind === "without-record") {
        return new Response(JSON.stringify({ message: putOutcome.message }), {
          status: 202,
          headers: {
            "content-type": "application/json",
            "x-dux-accepted": "without-record",
          },
        })
      }
      if (putOutcome.kind === "failed-record") {
        return new Response(
          JSON.stringify({
            id: "op-8",
            state: "failed",
            kind: "config.write",
            message: putOutcome.message,
          }),
          {
            status: 202,
            headers: {
              "content-type": "application/json",
              "x-dux-operation": "op-8",
            },
          },
        )
      }
      if (putOutcome.kind === "partial-record") {
        return new Response(
          JSON.stringify({
            id: putOutcome.operation,
            state: "partial",
            kind: "config.write",
            message: putOutcome.message,
            ...(putOutcome.segments ? { segments: putOutcome.segments } : {}),
          }),
          {
            status: 202,
            headers: {
              "content-type": "application/json",
              "x-dux-operation": putOutcome.operation,
            },
          },
        )
      }
      return new Response(JSON.stringify(putOutcome.response), {
        status: 200,
        headers: { "content-type": "application/json" },
      })
    }
  }
  return new Response("{}", { status: 200, headers: { "content-type": "application/json" } })
})

beforeEach(() => {
  bootstrapProvidersVersion = "v1"
  readSnapshot = sampleSnapshot("v1")
  failRead = null
  holdRead = null
  holdPut = null
  putOutcome = {
    kind: "ok",
    response: {
      version: "v2",
      default_provider: "claude",
      message: "Saved provider settings for aider.",
      segments: ["Saved provider settings for ", { name: "aider", quoted: false }, "."],
    },
  }
  lastPutUrl = ""
  lastPutBody = null
  fetchMock.mockClear()
  notifySpies.notifySuccess.mockClear()
  notifySpies.notifyError.mockClear()
  notifySpies.notifyInfo.mockClear()
  notifySpies.notifyWarning.mockClear()
  notifySpies.notifyStatus.mockClear()
  notifySpies.dismissNotification.mockClear()
  vi.stubGlobal("location", { host: "localhost:0" })
  vi.stubGlobal("localStorage", {
    getItem: () => null,
    setItem: () => {},
    removeItem: () => {},
  })
  vi.stubGlobal("window", { addEventListener: () => {} })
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
    expect(mod.getSnapshot().bootstrap).not.toBeNull()
  })
  return mod
}

// dux's own unkeyed status for a providers save that went through, which
// reaches the browser that asked as well as the answer does.
function savedByDux(store: Awaited<ReturnType<typeof loadStore>>) {
  store.eventsSocket.onEvent({
    event: "status",
    tone: "info",
    message: "Saved provider settings for aider.",
    segments: ["Saved provider settings for ", { name: "aider", quoted: false }, "."],
  })
}

describe("store providers dialog", () => {
  it("loads providers on open, ignores reads superseded by close, and retries after load error", async () => {
    const store = await loadStore()
    let releaseRead!: () => void
    holdRead = new Promise<void>((resolve) => {
      releaseRead = resolve
    })

    const fakeOpener = { isConnected: true } as unknown as HTMLElement
    store.openProvidersDialog(() => fakeOpener)
    expect(store.providersDialogReturnFocus()).toBe(fakeOpener)
    expect(store.getSnapshot().providersDialogOpen).toBe(true)
    expect(store.getSnapshot().providersLoading).toBe(true)
    expect(store.getSnapshot().providersDraft).toBeNull()

    // Close before the in-flight read resolves: the stale response must not populate or reopen.
    store.closeProvidersDialog()
    releaseRead()
    await Promise.resolve()
    await Promise.resolve()
    expect(store.getSnapshot().providersDialogOpen).toBe(false)
    expect(store.getSnapshot().providersDraft).toBeNull()

    holdRead = null
    failRead = "Could not read config.toml."
    store.openProvidersDialog()
    await vi.waitFor(() => {
      expect(store.getSnapshot().providersLoading).toBe(false)
    })
    expect(store.getSnapshot().providersLoadError).toContain("Could not read config.toml.")
    expect(store.getSnapshot().providersDraft).toBeNull()

    failRead = null
    store.retryLoadProviders()
    await vi.waitFor(() => {
      expect(store.getSnapshot().providersDraft).not.toBeNull()
    })
    expect(store.getSnapshot().providersLoadError).toBeNull()
    expect(store.getSnapshot().providersDraft?.items.map((p) => p.name)).toEqual([
      "claude",
      "aider",
    ])
  })

  it("saves the whole set, leaves its confirmation with chips to dux's status, closes, and refetches bootstrap", async () => {
    const store = await loadStore()

    store.openProvidersDialog()
    await vi.waitFor(() => {
      expect(store.getSnapshot().providersDraft).not.toBeNull()
    })

    const draft = store.getSnapshot().providersDraft!
    const edited = {
      ...draft,
      items: updateProvider(draft.items, draft.items[1].key, { argsText: "--yes-always" }),
    }

    let releasePut!: () => void
    holdPut = new Promise<void>((resolve) => {
      releasePut = resolve
    })
    bootstrapProvidersVersion = "v2"
    const savePromise = store.saveProviders(edited)
    expect(store.getSnapshot().providersSaving).toBe(true)

    releasePut()
    await savePromise

    expect(lastPutUrl).toBe("/api/v1/providers")
    expect(lastPutBody).toMatchObject({
      version: "v1",
      providers: [
        expect.objectContaining({ name: "claude" }),
        expect.objectContaining({
          name: "aider",
          settings: expect.objectContaining({ args: ["--yes-always"] }),
        }),
      ],
    })
    expect(store.getSnapshot().providersDialogOpen).toBe(false)
    expect(store.getSnapshot().providersSaving).toBe(false)
    savedByDux(store)
    expect(notifySpies.notifySuccess).not.toHaveBeenCalled()
    expect(notifySpies.notifyStatus).toHaveBeenCalledTimes(1)
    expect(notifySpies.notifyStatus).toHaveBeenCalledWith(
      "info",
      ["Saved provider settings for ", { name: "aider", quoted: false }, "."],
      { id: "dux-anon-status", sticky: false },
    )
    await vi.waitFor(() => {
      expect(store.getSnapshot().bootstrap?.providers_version).toBe("v2")
    })
  })

  it("keeps edits and raises stale notice on 409, and reloads cleanly on reloadProvidersDraft", async () => {
    const store = await loadStore()

    store.openProvidersDialog()
    await vi.waitFor(() => {
      expect(store.getSnapshot().providersDraft).not.toBeNull()
    })
    const epochBefore = store.getSnapshot().providersDraftEpoch

    putOutcome = { kind: "stale" }
    await store.saveProviders(store.getSnapshot().providersDraft!)

    expect(store.getSnapshot().providersDialogOpen).toBe(true)
    expect(store.getSnapshot().providersSaving).toBe(false)
    expect(store.getSnapshot().providersConflict).toContain("Reload providers")
    expect(notifySpies.notifyError).not.toHaveBeenCalled()

    store.dismissProvidersConflict()
    expect(store.getSnapshot().providersConflict).toBeNull()

    putOutcome = { kind: "stale" }
    await store.saveProviders(store.getSnapshot().providersDraft!)
    expect(store.getSnapshot().providersConflict).not.toBeNull()

    readSnapshot = sampleSnapshot("v2")
    await store.reloadProvidersDraft()
    expect(store.getSnapshot().providersConflict).toBeNull()
    expect(store.getSnapshot().providersDraft?.baseline.version).toBe("v2")
    expect(store.getSnapshot().providersDraftEpoch).toBeGreaterThan(epochBefore)
  })

  it("surfaces the server sentence on 423 driven-row refusal without force_connected and without losing edits", async () => {
    const store = await loadStore()

    store.openProvidersDialog()
    await vi.waitFor(() => {
      expect(store.getSnapshot().providersDraft).not.toBeNull()
    })

    const drivenSentence =
      "This would also change the agent \"refactor\", which is being driven from Chrome on macOS right now, and only the device driving it can change it, so dux did not make the change. Take that agent over on this device first, then try again."
    putOutcome = { kind: "driven", message: drivenSentence }
    await store.saveProviders(store.getSnapshot().providersDraft!)

    expect(lastPutUrl).not.toContain("force_connected")
    expect(store.getSnapshot().providersDialogOpen).toBe(true)
    expect(store.getSnapshot().providersSaving).toBe(false)
    expect(store.getSnapshot().providersDrivenRefusal).toBe(drivenSentence)
    expect(store.getSnapshot().providersConflict).toBeNull()
    expect(notifySpies.notifyError).not.toHaveBeenCalled()

    store.dismissProvidersDrivenRefusal()
    expect(store.getSnapshot().providersDrivenRefusal).toBeNull()
  })

  it("keeps the driving device and the agent in a 423 sentence as chips", async () => {
    const store = await loadStore()

    store.openProvidersDialog()
    await vi.waitFor(() => {
      expect(store.getSnapshot().providersDraft).not.toBeNull()
    })

    const sentence =
      "This would also change the agent \"refactor\", which is being driven from Chrome on macOS right now, and only the device driving it can change it, so dux did not make the change. Take that agent over on this device first, then try again."
    putOutcome = {
      kind: "driven",
      message: sentence,
      segments: [
        "This would also change the agent ",
        { name: "refactor", quoted: true },
        ", which is being driven from ",
        { name: "Chrome on macOS", quoted: false },
        " right now, and only the device driving it can change it, so dux did not make the change. Take that agent over on this device first, then try again.",
      ],
    }
    await store.saveProviders(store.getSnapshot().providersDraft!)

    const { proseText } = await import("./prose")
    const refusal = store.getSnapshot().providersDrivenRefusal
    const parts = typeof refusal === "string" ? [refusal] : (refusal ?? [])
    expect(proseText(parts)).toBe(sentence)
    const chips = parts.flatMap((segment) =>
      typeof segment === "string" ? [] : [segment.name],
    )
    expect(chips).toEqual(["refactor", "Chrome on macOS"])
  })

  it("toasts a 400 validation refusal from the server and keeps the dialog open", async () => {
    const store = await loadStore()

    store.openProvidersDialog()
    await vi.waitFor(() => {
      expect(store.getSnapshot().providersDraft).not.toBeNull()
    })

    putOutcome = { kind: "bad", message: "Provider \"aider\" has no command." }
    await store.saveProviders(store.getSnapshot().providersDraft!)

    expect(store.getSnapshot().providersDialogOpen).toBe(true)
    expect(store.getSnapshot().providersSaving).toBe(false)
    expect(notifySpies.notifyError).toHaveBeenCalledWith("Provider \"aider\" has no command.")
  })

  it("clears prior conflict and driven notices when a retry save starts, and ignores concurrent set-aside or reload during save or reload", async () => {
    const store = await loadStore()

    store.openProvidersDialog()
    await vi.waitFor(() => {
      expect(store.getSnapshot().providersDraft).not.toBeNull()
    })

    putOutcome = { kind: "driven", message: "Another device is driving refactor." }
    await store.saveProviders(store.getSnapshot().providersDraft!)
    expect(store.getSnapshot().providersDrivenRefusal).toBe("Another device is driving refactor.")

    let releasePut!: () => void
    holdPut = new Promise<void>((resolve) => {
      releasePut = resolve
    })
    putOutcome = { kind: "bad", message: "Provider \"aider\" has no command." }
    const retryPromise = store.saveProviders(store.getSnapshot().providersDraft!)
    expect(store.getSnapshot().providersSaving).toBe(true)
    expect(store.getSnapshot().providersDrivenRefusal).toBeNull()
    expect(store.getSnapshot().providersConflict).toBeNull()

    fetchMock.mockClear()
    store.setAsideProvidersDraft(store.getSnapshot().providersDraft!, 1)
    expect(store.getSnapshot().providersDialogOpen).toBe(true)
    expect(notifySpies.notifyInfo).not.toHaveBeenCalled()
    await store.reloadProvidersDraft()
    expect(fetchMock).not.toHaveBeenCalled()

    releasePut()
    await retryPromise
    expect(store.getSnapshot().providersSaving).toBe(false)
    expect(store.getSnapshot().providersDrivenRefusal).toBeNull()
    expect(store.getSnapshot().providersConflict).toBeNull()
    expect(notifySpies.notifyError).toHaveBeenCalledWith("Provider \"aider\" has no command.")

    let releaseRead!: () => void
    holdRead = new Promise<void>((resolve) => {
      releaseRead = resolve
    })
    fetchMock.mockClear()
    const reloadPromise = store.reloadProvidersDraft()
    expect(store.getSnapshot().providersReloading).toBe(true)
    await store.reloadProvidersDraft()
    await store.saveProviders(store.getSnapshot().providersDraft!)
    const providerCalls = fetchMock.mock.calls.filter(([url]) =>
      String(url).includes("/api/v1/providers"),
    )
    expect(providerCalls).toHaveLength(1)

    releaseRead()
    await reloadPromise
    expect(store.getSnapshot().providersReloading).toBe(false)
  })

  it("sets edits aside on Back, restores them on reopen, and flags stale edits when bootstrap version moved on", async () => {
    const store = await loadStore()

    store.openProvidersDialog()
    await vi.waitFor(() => {
      expect(store.getSnapshot().providersDraft).not.toBeNull()
    })

    const draft = store.getSnapshot().providersDraft!
    const edited = {
      ...draft,
      selectedKey: draft.items[1].key,
      items: updateProvider(draft.items, draft.items[1].key, { command: "aider-next" }),
    }
    store.setAsideProvidersDraft(edited, 1)

    expect(store.getSnapshot().providersDialogOpen).toBe(false)
    expect(notifySpies.notifyInfo).toHaveBeenCalledTimes(1)
    expect(notifySpies.notifyInfo.mock.calls[0][1]).toMatchObject({
      id: "providers-set-aside",
      sticky: true,
      action: expect.objectContaining({ label: "Restore" }),
    })

    fetchMock.mockClear()
    store.restoreSetAsideProviders()
    expect(store.getSnapshot().providersDialogOpen).toBe(true)
    expect(store.getSnapshot().providersDraft?.items[1].command).toBe("aider-next")
    expect(store.getSnapshot().providersDraft?.selectedKey).toBe(draft.items[1].key)
    expect(store.getSnapshot().providersConflict).toBeNull()
    expect(notifySpies.dismissNotification).toHaveBeenCalledWith("providers-set-aside")
    expect(fetchMock).not.toHaveBeenCalled()

    const behindEdit = {
      ...edited,
      baseline: { ...edited.baseline, version: "v0" },
    }
    store.setAsideProvidersDraft(behindEdit, 1)
    store.openProvidersDialog()
    expect(store.getSnapshot().providersDialogOpen).toBe(true)
    expect(store.getSnapshot().providersDraft?.items[1].command).toBe("aider-next")
    expect(store.getSnapshot().providersConflict).toContain("changed elsewhere")
  })

  it.each([
    [
      "refused as changed underneath",
      () => (putOutcome = { kind: "stale" }),
      "notifyWarning",
      "The provider list changed after its dialog read it, so your edits were not saved. Open Providers to edit the list as it is now.",
    ],
    [
      "refused",
      () => (putOutcome = { kind: "bad", message: "Provider \"aider\" has no command." }),
      "notifyError",
      "Provider \"aider\" has no command.",
    ],
  ] as const)(
    "tells a save dux %s after Close while saving in a notice, once, and leaves the dialog opened since alone",
    async (_answer, answering, level, said) => {
      const store = await loadStore()
      store.openProvidersDialog()
      await vi.waitFor(() => expect(store.getSnapshot().providersDraft).not.toBeNull())
      answering()
      let releasePut!: () => void
      holdPut = new Promise<void>((resolve) => {
        releasePut = resolve
      })
      const saving = store.saveProviders(store.getSnapshot().providersDraft!)
      store.leaveProvidersWhileSaving()
      expect(store.getSnapshot().providersDialogOpen).toBe(false)
      store.openProvidersDialog()
      await vi.waitFor(() => expect(store.getSnapshot().providersDraft).not.toBeNull())
      const draft = store.getSnapshot().providersDraft
      const epoch = store.getSnapshot().providersDraftEpoch
      releasePut()
      await saving
      expect(notifySpies[level]).toHaveBeenCalledTimes(1)
      expect(notifySpies[level].mock.calls[0][0]).toEqual(said)
      expect(store.getSnapshot().providersDialogOpen).toBe(true)
      expect(store.getSnapshot().providersDraft).toBe(draft)
      expect(store.getSnapshot().providersDraftEpoch).toBe(epoch)
      expect(store.getSnapshot().providersConflict).toBeNull()
      expect(store.getSnapshot().providersDrivenRefusal).toBeNull()
    },
  )

  it("tells each of two saves left by Close while saving in its own notice", async () => {
    const store = await loadStore()
    const leaveOneSave = async () => {
      store.openProvidersDialog()
      await vi.waitFor(() => expect(store.getSnapshot().providersDraft).not.toBeNull())
      let release!: () => void
      holdPut = new Promise<void>((resolve) => {
        release = resolve
      })
      const saving = store.saveProviders(store.getSnapshot().providersDraft!)
      store.leaveProvidersWhileSaving()
      expect(store.getSnapshot().providersDialogOpen).toBe(false)
      return { release, saving }
    }
    const first = await leaveOneSave()
    const second = await leaveOneSave()

    putOutcome = { kind: "bad", message: "Provider \"aider\" has no command." }
    first.release()
    await first.saving
    expect(notifySpies.notifyError).toHaveBeenCalledTimes(1)
    expect(notifySpies.notifyError).toHaveBeenCalledWith("Provider \"aider\" has no command.")

    putOutcome = { kind: "bad", message: "Provider \"claude\" has no command." }
    second.release()
    await second.saving
    expect(notifySpies.notifyError).toHaveBeenCalledTimes(2)
    expect(notifySpies.notifyError).toHaveBeenLastCalledWith("Provider \"claude\" has no command.")
  })

  it("leaves the confirmation of each of two saves left by Close while saving that went through to dux's status, and the dialog opened since alone", async () => {
    const store = await loadStore()
    const leaveOneSave = async () => {
      store.openProvidersDialog()
      await vi.waitFor(() => expect(store.getSnapshot().providersDraft).not.toBeNull())
      let release!: () => void
      holdPut = new Promise<void>((resolve) => {
        release = resolve
      })
      const saving = store.saveProviders(store.getSnapshot().providersDraft!)
      store.leaveProvidersWhileSaving()
      return { release, saving }
    }
    const first = await leaveOneSave()
    const second = await leaveOneSave()
    store.openProvidersDialog()
    await vi.waitFor(() => expect(store.getSnapshot().providersDraft).not.toBeNull())
    const draft = store.getSnapshot().providersDraft
    first.release()
    await first.saving
    savedByDux(store)
    second.release()
    await second.saving
    savedByDux(store)
    expect(notifySpies.notifyStatus).toHaveBeenCalledTimes(2)
    for (const spy of ["notifySuccess", "notifyInfo", "notifyWarning", "notifyError"] as const) {
      expect(notifySpies[spy]).not.toHaveBeenCalled()
    }
    expect(store.getSnapshot().providersDialogOpen).toBe(true)
    expect(store.getSnapshot().providersDraft).toBe(draft)
  })

  it.each([false, true])(
    "never calls saved a providers save dux is still writing (left by Close while saving: %s)",
    async (left) => {
      const store = await loadStore()
      store.openProvidersDialog()
      await vi.waitFor(() => expect(store.getSnapshot().providersDraft).not.toBeNull())
      putOutcome = {
        kind: "still-writing",
        message: "dux is still writing the provider settings to config.toml.",
      }
      const saving = store.saveProviders(store.getSnapshot().providersDraft!)
      if (left) store.leaveProvidersWhileSaving()
      await saving
      expect(store.getSnapshot().providersDialogOpen).toBe(false)
      for (const spy of ["notifySuccess", "notifyInfo", "notifyWarning", "notifyError"] as const) {
        expect(notifySpies[spy]).not.toHaveBeenCalled()
      }
    },
  )

  it("keeps the dialog and edits open with dux's sentence, once, when the write failed", async () => {
    const store = await loadStore()
    store.openProvidersDialog()
    await vi.waitFor(() => expect(store.getSnapshot().providersDraft).not.toBeNull())
    const draft = store.getSnapshot().providersDraft!
    const edited = {
      ...draft,
      items: updateProvider(draft.items, draft.items[1].key, { argsText: "--yes-always" }),
    }
    const sentence = [
      "Could not save provider ",
      { name: "aider", quoted: false },
      ": the config file is read-only.",
    ]
    putOutcome = {
      kind: "failed",
      message: "Could not save provider aider: the config file is read-only.",
      segments: sentence,
    }

    await store.saveProviders(edited)

    expect(store.getSnapshot().providersDialogOpen).toBe(true)
    expect(store.getSnapshot().providersSaving).toBe(false)
    // The draft is not reloaded over the edits the form still holds.
    expect(store.getSnapshot().providersDraft).toBe(draft)
    expect(notifySpies.notifyError).toHaveBeenCalledTimes(1)
    expect(notifySpies.notifyError).toHaveBeenCalledWith(sentence)
    expect(notifySpies.notifySuccess).not.toHaveBeenCalled()
  })

  it("warns once when dux wrote only half, then shows the list as dux holds it and never calls it saved", async () => {
    const store = await loadStore()
    store.openProvidersDialog()
    await vi.waitFor(() => expect(store.getSnapshot().providersDraft).not.toBeNull())
    const draft = store.getSnapshot().providersDraft!
    const edited = {
      ...draft,
      items: updateProvider(draft.items, draft.items[1].key, { argsText: "--yes-always" }),
    }
    const sentence = [
      "The providers were written to ",
      { name: "config.toml", quoted: false },
      " but not to the database.",
    ]
    putOutcome = {
      kind: "half-saved",
      message:
        "The providers were written to config.toml but not to the database.",
      segments: sentence,
      operation: "op-7",
    }
    readSnapshot = sampleSnapshot("v2")
    bootstrapProvidersVersion = "v2"

    await store.saveProviders(edited)

    expect(store.getSnapshot().providersDialogOpen).toBe(true)
    expect(store.getSnapshot().providersSaving).toBe(false)
    // The list dux holds, not the edits that were only half written.
    expect(store.getSnapshot().providersDraft?.baseline.version).toBe("v2")
    expect(store.getSnapshot().providersDraft?.items[1].argsText).toBe("--watch-files")
    expect(notifySpies.notifyWarning).toHaveBeenCalledTimes(1)
    expect(notifySpies.notifyWarning).toHaveBeenCalledWith(sentence, { sticky: true })
    expect(notifySpies.notifySuccess).not.toHaveBeenCalled()
    // dux's own status for the record it named is not a second telling.
    expect(notifySpies.dismissNotification).toHaveBeenCalledWith("op-7")
    store.eventsSocket.onEvent({
      event: "status",
      key: "op-7",
      tone: "error",
      message: "The provider save failed.",
    })
    expect(notifySpies.notifyStatus).not.toHaveBeenCalledWith(
      "error",
      "The provider save failed.",
      expect.anything(),
    )
  })

  it("warns once when only half was written after Close while saving, and does not repeat dux's later status", async () => {
    const store = await loadStore()
    store.openProvidersDialog()
    await vi.waitFor(() => expect(store.getSnapshot().providersDraft).not.toBeNull())
    const sentence = "The providers were written to config.toml but not to the database."
    putOutcome = { kind: "half-saved", message: sentence, segments: [sentence], operation: "op-7" }
    let releasePut!: () => void
    holdPut = new Promise<void>((resolve) => {
      releasePut = resolve
    })
    const saving = store.saveProviders(store.getSnapshot().providersDraft!)
    store.leaveProvidersWhileSaving()
    expect(store.getSnapshot().providersDialogOpen).toBe(false)
    releasePut()
    await saving

    expect(notifySpies.notifyWarning).toHaveBeenCalledTimes(1)
    expect(notifySpies.notifyWarning).toHaveBeenCalledWith([sentence], { sticky: true })
    expect(notifySpies.notifyError).not.toHaveBeenCalled()
    expect(notifySpies.dismissNotification).toHaveBeenCalledWith("op-7")

    store.eventsSocket.onEvent({
      event: "status",
      key: "op-7",
      tone: "error",
      message: "The provider save failed.",
    })
    expect(notifySpies.notifyStatus).not.toHaveBeenCalledWith(
      "error",
      "The provider save failed.",
      expect.anything(),
    )
  })

  it("keeps the dialog and edits open with dux's sentence, once, when the save's record had already failed", async () => {
    const store = await loadStore()
    store.openProvidersDialog()
    await vi.waitFor(() => expect(store.getSnapshot().providersDraft).not.toBeNull())
    const draft = store.getSnapshot().providersDraft!
    const sentence = "The provider list already failed to save."
    putOutcome = { kind: "failed-record", message: sentence }

    await store.saveProviders(draft)

    expect(store.getSnapshot().providersDialogOpen).toBe(true)
    expect(store.getSnapshot().providersDraft).toBe(draft)
    expect(store.getSnapshot().providersSaving).toBe(false)
    expect(notifySpies.notifyError).toHaveBeenCalledTimes(1)
    expect(notifySpies.notifyError).toHaveBeenCalledWith(sentence)
    expect(notifySpies.dismissNotification).toHaveBeenCalledWith("op-8")
    expect(notifySpies.notifySuccess).not.toHaveBeenCalled()
  })

  it("tells dux's sentence once for a save it took without a record, and closes", async () => {
    const store = await loadStore()
    store.openProvidersDialog()
    await vi.waitFor(() => expect(store.getSnapshot().providersDraft).not.toBeNull())
    putOutcome = {
      kind: "without-record",
      message: "dux took the provider save, but keeps no record of it.",
    }

    await store.saveProviders(store.getSnapshot().providersDraft!)

    expect(store.getSnapshot().providersDialogOpen).toBe(false)
    expect(notifySpies.notifyInfo).toHaveBeenCalledTimes(1)
    expect(notifySpies.notifyInfo).toHaveBeenCalledWith(
      "dux took the provider save, but keeps no record of it.",
    )
    expect(notifySpies.notifySuccess).not.toHaveBeenCalled()
    expect(notifySpies.notifyError).not.toHaveBeenCalled()
  })

  it("warns once, suppresses dux's status for the same record, and reloads the list when a 202 record already ended partly", async () => {
    const store = await loadStore()
    store.openProvidersDialog()
    await vi.waitFor(() => expect(store.getSnapshot().providersDraft).not.toBeNull())
    const draft = store.getSnapshot().providersDraft!
    const edited = {
      ...draft,
      items: updateProvider(draft.items, draft.items[1].key, { argsText: "--yes-always" }),
    }
    const sentence = [
      "Saved provider settings to ",
      { name: "config.toml", quoted: false },
      ", but dux could not adopt them.",
    ]
    putOutcome = {
      kind: "partial-record",
      message: "Saved provider settings to config.toml, but dux could not adopt them.",
      segments: sentence,
      operation: "op-5",
    }
    readSnapshot = sampleSnapshot("v2")
    bootstrapProvidersVersion = "v2"

    await store.saveProviders(edited)

    expect(store.getSnapshot().providersDialogOpen).toBe(true)
    expect(store.getSnapshot().providersSaving).toBe(false)
    expect(store.getSnapshot().providersDraft?.baseline.version).toBe("v2")
    expect(notifySpies.notifyWarning).toHaveBeenCalledTimes(1)
    expect(notifySpies.notifyWarning).toHaveBeenCalledWith(sentence, { sticky: true })
    expect(notifySpies.notifyError).not.toHaveBeenCalled()
    expect(notifySpies.notifySuccess).not.toHaveBeenCalled()
    expect(notifySpies.dismissNotification).toHaveBeenCalledWith("op-5")

    store.eventsSocket.onEvent({
      event: "status",
      key: "op-5",
      tone: "warning",
      message: "Saved provider settings to config.toml, but dux could not adopt them.",
    })
    expect(notifySpies.notifyStatus).not.toHaveBeenCalled()
  })

  it("warns once and suppresses dux's status for a 202 partial record after Close while saving", async () => {
    const store = await loadStore()
    store.openProvidersDialog()
    await vi.waitFor(() => expect(store.getSnapshot().providersDraft).not.toBeNull())
    const sentence = "Saved provider settings to config.toml, but dux could not adopt them."
    putOutcome = { kind: "partial-record", message: sentence, operation: "op-5" }
    let releasePut!: () => void
    holdPut = new Promise<void>((resolve) => {
      releasePut = resolve
    })
    const saving = store.saveProviders(store.getSnapshot().providersDraft!)
    store.leaveProvidersWhileSaving()
    expect(store.getSnapshot().providersDialogOpen).toBe(false)
    releasePut()
    await saving

    expect(notifySpies.notifyWarning).toHaveBeenCalledTimes(1)
    expect(notifySpies.notifyWarning).toHaveBeenCalledWith(sentence, { sticky: true })
    expect(notifySpies.notifyError).not.toHaveBeenCalled()
    expect(notifySpies.dismissNotification).toHaveBeenCalledWith("op-5")

    store.eventsSocket.onEvent({
      event: "status",
      key: "op-5",
      tone: "warning",
      message: sentence,
    })
    expect(notifySpies.notifyStatus).not.toHaveBeenCalled()
  })
})
