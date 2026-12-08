import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

// Loaded once at collection, where no test timeout applies and, with no window
// stubbed yet, the store boots nothing. Its first load is by far the slowest
// step in the file; left to the first test, a busy machine pushes that test
// past its timeout. Every test still imports its own fresh instance after
// `vi.resetModules`.
import "./store"

// Mock sonner so the store's `import { toast } from "sonner"` picks up spies; the
// saveMacros null-bootstrap guard surfaces an error toast we assert on.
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

import type { MacroView } from "./types"
import type { Bootstrap } from "./bootstrapApi"
import { macroPayloadBytes, type MacrosEdit } from "./macros"
import { chip, proseText } from "./prose"
import type { SelectedTarget } from "./store"
import { duxAnswer } from "@/test/duxAnswer"
import { FakeWebSocket } from "@/test/fakeWebSocket"
import { toastChips, toastText } from "@/test/toastText"

// `store` reads `location`/`localStorage`, registers a `popstate` listener, and
// at module load constructs an `EventsSocket` and fetches bootstrap. Stub the
// minimum so the import succeeds.
//
// Macros moved off the broadcast ViewModel onto the `GET /api/v1/bootstrap`
// document, so the dialog seeds from `state.bootstrap.macros`. The
// boot path fetches it at module load; tests control its body via the
// `bootstrapMacros` variable the fetch double reads at call time.

let bootstrapMacros: MacroView[] = []
// When set, the bootstrap fetch fails so `state.bootstrap` stays null; the
// window the saveMacros guard protects against.
let failBootstrap = false
let failMacrosPut = false
let bootstrapMacrosVersion: string | undefined
let staleMacrosPut = false
let holdMacrosPut: Promise<void> | null = null
let savedMacrosVersion: string | undefined
let staleGlobalEnvPut = false

function makeBootstrap(macros: MacroView[]): Bootstrap {
  return {
    available_providers: [],
    macros,
    ...(bootstrapMacrosVersion === undefined
      ? {}
      : { macros_version: bootstrapMacrosVersion }),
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

// When set, answers each request it returns a reply for, in place of the routes below.
let answerFor: ((url: string, init?: RequestInit) => Promise<Response> | undefined) | null = null

function reply(status: number, body?: unknown): Response {
  const text = body === undefined ? "" : typeof body === "string" ? body : JSON.stringify(body)
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => JSON.parse(text),
    text: async () => text,
    headers: { get: () => null },
  } as unknown as Response
}

// The headers of dux's answer to a whole-set save whose list changed since the
// dialog read it.
const CHANGED_LIST_HEADERS: Record<string, string> = {
  "x-dux-reason": "changed",
  "x-dux-subject": "list",
}

// dux's answer to a whole-set save it could not write to config.toml.
function notWritten(what: "macros were" | "global environment variables were"): Response {
  return duxAnswer(500, { "x-dux-reason": "failed" }, [
    `The ${what} not saved: disk full. Nothing changed; check that `,
    chip("config.toml"),
    " can be written, then save again.",
  ])
}

const NOT_WRITTEN_ENV = [
  "The global environment variables were not saved: disk full. Nothing changed; check that ",
  chip("config.toml"),
  " can be written, then save again.",
]

// dux's answer to a change it took whose config.toml write is followed by a record.
function writeRecord(state: "running" | "failed", message: string, id = "op-7"): Response {
  return new Response(JSON.stringify({ id, state, kind: "config.write", message }), {
    status: 202,
    headers: {
      "content-type": "application/json",
      "x-dux-operation": id,
      location: `/api/v1/operations/${id}`,
    },
  })
}

// dux's answer for a change it took whose operation record it cannot find.
function acceptedWithoutRecord(message: string): Response {
  return new Response(JSON.stringify({ message }), {
    status: 202,
    headers: { "content-type": "application/json", "x-dux-accepted": "without-record" },
  })
}

function heldReply() {
  let answer!: (response: Response) => void
  const promise = new Promise<Response>((resolve) => {
    answer = resolve
  })
  return { promise, answer }
}

const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
  const own = answerFor?.(String(url), init)
  if (own !== undefined) return own
  // The public status route answers as every dux does: no password here.
  if (String(url).includes("/api/v1/auth/status")) {
    return new Response(
      JSON.stringify({ password_set: false, required_here: false, signed_in: false }),
      { status: 200, headers: { "content-type": "application/json" } },
    )
  }
  const u = String(url)
  if (u.includes("/api/v1/bootstrap")) {
    if (failBootstrap) {
      return {
        ok: false,
        status: 500,
        json: async () => null,
        text: async () => "bootstrap unavailable",
        headers: { get: () => null },
      } as unknown as Response
    }
    return {
      ok: true,
      status: 200,
      json: async () => makeBootstrap(bootstrapMacros),
      text: async () => "",
      headers: { get: () => null },
    } as unknown as Response
  }
  if (u.includes("/api/v1/global-env") && staleGlobalEnvPut) {
    const body = JSON.stringify({
      error: "changed",
      message:
        "The global environment changed after this dialog read it, so nothing was saved. Reload to see the change, then make your edit again.",
    })
    return {
      ok: false,
      status: 409,
      json: async () => JSON.parse(body),
      text: async () => body,
      headers: { get: (name: string) => CHANGED_LIST_HEADERS[name] ?? null },
    } as unknown as Response
  }
  if (u.includes("/api/v1/macros")) {
    if (holdMacrosPut) await holdMacrosPut
    if (staleMacrosPut) {
      const body = JSON.stringify({
        error: "changed",
        message: "The macro list changed after this dialog read it.",
      })
      return {
        ok: false,
        status: 409,
        json: async () => JSON.parse(body),
        text: async () => body,
        headers: { get: (name: string) => CHANGED_LIST_HEADERS[name] ?? null },
      } as unknown as Response
    }
    if (failMacrosPut) {
      return {
        ok: false,
        status: 400,
        json: async () => null,
        text: async () => "macros rejected",
        headers: { get: () => null },
      } as unknown as Response
    }
    const saved =
      savedMacrosVersion === undefined
        ? ""
        : JSON.stringify({ version: savedMacrosVersion })
    return {
      ok: true,
      status: 200,
      json: async () => (saved ? JSON.parse(saved) : null),
      text: async () => saved,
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
})

beforeEach(() => {
  bootstrapMacros = []
  failBootstrap = false
  failMacrosPut = false
  bootstrapMacrosVersion = undefined
  staleMacrosPut = false
  holdMacrosPut = null
  savedMacrosVersion = undefined
  staleGlobalEnvPut = false
  answerFor = null
  // The toast spies outlive `vi.resetModules`: a count taken in one test must
  // not include another's calls.
  vi.clearAllMocks()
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

// `vi.resetModules` gives the next test a fresh store but does not stop this
// one: its app socket would keep reconnecting on real timers, and every socket
// and request it makes would land on the next test's fakes.
afterEach(async () => {
  const store = await import("./store")
  store.eventsSocket.dispose()
  vi.unstubAllGlobals()
})

// Load the store and wait for the bootstrap fetch to settle,
// so `state.bootstrap.macros` is the `bootstrapMacros` set by the test.
async function loadStore() {
  const mod = await import("./store")
  await vi.waitFor(() => {
    expect(mod.getSnapshot().booted).toBe(true)
    expect(mod.getSnapshot().bootstrap).not.toBeNull()
  })
  return mod
}

// Load the store with the bootstrap fetch failing, so `state.bootstrap` stays
// null (consumers fall back to defaults). Used to exercise the saveMacros guard.
async function loadStoreNoBootstrap() {
  const mod = await import("./store")
  await vi.waitFor(() => {
    expect(mod.getSnapshot().booted).toBe(true)
  })
  expect(mod.getSnapshot().bootstrap).toBeNull()
  return mod
}

// An editing session over `saved` at `version` whose edited list is `macros`,
// each matched to the saved macro of the same name.
function editOf(
  saved: MacroView[],
  macros: MacroView[],
  version: string | null,
  selected: number | null = null,
): MacrosEdit {
  return {
    macros: macros.map((m) => {
      const origin = saved.findIndex((s) => s.name === m.name)
      return { ...m, origin: origin === -1 ? null : origin }
    }),
    baseline: saved,
    version,
    selected,
  }
}

function draftMacros(edit: MacrosEdit | null): MacroView[] | undefined {
  return edit?.macros.map(({ name, text, surface }) => ({ name, text, surface }))
}

describe("store macros dialog", () => {
  const seed: MacroView[] = [
    { name: "Review", text: "review this", surface: "agent" },
    { name: "Build", text: "cargo build", surface: "terminal" },
  ]

  it("openMacrosDialog seeds the draft from the bootstrap macros (copied)", async () => {
    bootstrapMacros = seed
    const mod = await loadStore()

    mod.openMacrosDialog()
    const snap = mod.getSnapshot()
    expect(snap.macrosDialogOpen).toBe(true)
    expect(draftMacros(snap.macrosDraft)).toEqual(seed)
    expect(snap.macrosDraft?.macros[0]).not.toBe(snap.bootstrap?.macros[0])
  })

  it("openMacrosDialog seeds an empty draft when there are no macros", async () => {
    bootstrapMacros = []
    const mod = await loadStore()
    mod.openMacrosDialog()
    expect(draftMacros(mod.getSnapshot().macrosDraft)).toEqual([])
  })

  it("closeMacrosDialog clears the draft", async () => {
    bootstrapMacros = seed
    const mod = await loadStore()
    mod.openMacrosDialog()
    mod.closeMacrosDialog()
    const snap = mod.getSnapshot()
    expect(snap.macrosDialogOpen).toBe(false)
    expect(snap.macrosDraft).toBeNull()
  })

  it("openMacrosDialog before the bootstrap loads leaves the draft to the bootstrap", async () => {
    failBootstrap = true
    const mod = await loadStoreNoBootstrap()
    mod.openMacrosDialog()
    expect(mod.getSnapshot().macrosDialogOpen).toBe(true)
    expect(mod.getSnapshot().macrosDraft).toBeNull()
  })
})

describe("store global environment dialog", () => {
  function holdSave() {
    const held = heldReply()
    let saves = 0
    answerFor = (url, init) => {
      if (!url.includes("/api/v1/global-env") || init?.method !== "PUT") return undefined
      saves += 1
      // As a browser does, a request the app gives up on rejects.
      init.signal?.addEventListener("abort", () =>
        held.answer(Promise.reject(new DOMException("The operation was aborted.", "AbortError")) as never),
      )
      return held.promise
    }
    return { answer: held.answer, saves: () => saves }
  }

  it("keeps the dialog open with the reason when the app's own time limit runs out", async () => {
    const mod = await loadStore()
    holdSave()
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] })
    try {
      mod.openGlobalEnv()
      mod.saveGlobalEnv({ FOO: "edited" })
      await vi.advanceTimersByTimeAsync(15_000)
      await vi.waitFor(() => expect(mod.getSnapshot().globalEnvSaving).toBe(false))
    } finally {
      vi.useRealTimers()
    }
    expect(mod.getSnapshot().globalEnvOpen).toBe(true)
    expect(mod.getSnapshot().globalEnvRefusal).toBe(
      "The server did not answer within 15 seconds, so it is not known whether this was done. Look before trying it again.",
    )
  })

  it("a save the list changed under stays open with the edits and says what each way out does to them", async () => {
    const mod = await loadStore()
    staleGlobalEnvPut = true
    mod.openGlobalEnv()
    mod.saveGlobalEnv({ FOO: "edited" })
    await vi.waitFor(() => expect(mod.getSnapshot().globalEnvSaving).toBe(false))
    expect(mod.getSnapshot().globalEnvOpen).toBe(true)
    expect(mod.getSnapshot().globalEnvConflict).toBe(
      "The global environment changed after this dialog read it, so nothing was saved. Reload the environment shows it as it is now and drops your edits. Keep editing keeps them, but saving them is refused until you reload.",
    )
    expect(mod.getSnapshot().globalEnvRefusal).toBeNull()
  })

  it("sends one save while dux has it and closes the dialog once dux saved", async () => {
    const mod = await loadStore()
    const save = holdSave()
    mod.openGlobalEnv()
    mod.saveGlobalEnv({ FOO: "edited" })
    mod.saveGlobalEnv({ FOO: "edited" })
    expect(mod.getSnapshot().globalEnvSaving).toBe(true)
    expect(mod.getSnapshot().globalEnvOpen).toBe(true)
    await vi.waitFor(() => expect(save.saves()).toBe(1))
    save.answer(reply(200, { version: "v2" }))
    await vi.waitFor(() => expect(mod.getSnapshot().globalEnvOpen).toBe(false))
    expect(mod.getSnapshot().globalEnvSaving).toBe(false)
    expect(save.saves()).toBe(1)
  })

  it.each([
    ["dux could not write it", () => notWritten("global environment variables were"), NOT_WRITTEN_ENV],
    [
      "dux will not take a variable",
      () =>
        duxAnswer(400, { "x-dux-reason": "invalid", "x-dux-field": "env" }, [
          "The variable ",
          chip("1BAD"),
          " is not a name a shell takes, so nothing was saved.",
        ]),
      ["The variable ", chip("1BAD"), " is not a name a shell takes, so nothing was saved."],
    ],
    [
      "dux's record of the write says it failed",
      () => writeRecord("failed", "The global environment variables were not saved: disk full."),
      "The global environment variables were not saved: disk full.",
    ],
    ["no answer comes", () => Promise.reject(new TypeError("Failed to fetch")), "Could not reach the server."],
  ] as const)("keeps the dialog open with the reason when %s", async (_how, answered, said) => {
    const mod = await loadStore()
    const save = holdSave()
    mod.openGlobalEnv()
    mod.saveGlobalEnv({ FOO: "edited" })
    await vi.waitFor(() => expect(save.saves()).toBe(1))
    save.answer(answered() as Response)
    await vi.waitFor(() => expect(mod.getSnapshot().globalEnvSaving).toBe(false))
    expect(mod.getSnapshot().globalEnvOpen).toBe(true)
    expect(mod.getSnapshot().globalEnvRefusal).toEqual(said)
  })

  // dux tells the browser that asked that it saved, in a status of its own.
  it.each([
    ["saved", () => reply(200, { version: "v2" })],
    ["is still writing", () => writeRecord("running", "dux is still writing the global environment.")],
  ] as const)(
    "adds no notice of its own to a save dux %s after the person left, and leaves the dialog opened since alone",
    async (_answer, answered) => {
      const mod = await loadStore()
      const { toast } = await import("sonner")
      const save = holdSave()
      mod.openGlobalEnv()
      mod.saveGlobalEnv({ FOO: "edited" })
      await vi.waitFor(() => expect(save.saves()).toBe(1))
      mod.closeGlobalEnv()
      mod.openGlobalEnv()
      save.answer(answered())
      await new Promise((settled) => setTimeout(settled, 50))
      expect(toast.success).not.toHaveBeenCalled()
      expect(toast.info).not.toHaveBeenCalled()
      expect(mod.getSnapshot().globalEnvOpen).toBe(true)
      expect(mod.getSnapshot().globalEnvRefusal).toBeNull()
      expect(mod.getSnapshot().globalEnvConflict).toBeNull()
    },
  )

  it.each([
    ["could not write", () => notWritten("global environment variables were"), "error", NOT_WRITTEN_ENV],
  ] as const)(
    "tells a save dux %s after the person left in a notice, once, and leaves the dialog opened since alone",
    async (_answer, answered, level, said) => {
      const mod = await loadStore()
      const { toast } = await import("sonner")
      const save = holdSave()
      mod.openGlobalEnv()
      mod.saveGlobalEnv({ FOO: "edited" })
      await vi.waitFor(() => expect(save.saves()).toBe(1))
      mod.closeGlobalEnv()
      mod.openGlobalEnv()
      expect(mod.getSnapshot().globalEnvSaving).toBe(false)
      save.answer(answered())
      await vi.waitFor(() => expect(toast[level]).toHaveBeenCalledTimes(1))
      const body = vi.mocked(toast[level]).mock.calls[0]![0]
      expect(toastText(body)).toBe(proseText(said))
      expect(toastChips(body)).toEqual(["config.toml"])
      expect(mod.getSnapshot().globalEnvOpen).toBe(true)
      expect(mod.getSnapshot().globalEnvRefusal).toBeNull()
      expect(mod.getSnapshot().globalEnvConflict).toBeNull()
    },
  )
})

describe("a whole-set save dux refuses", () => {
  it.each(["/api/v1/macros", "/api/v1/global-env"])(
    "keeps the names dux sent as chips in the reason %s shows inside its dialog",
    async (route) => {
      const mod = await loadStore()
      answerFor = (url, init) =>
        url.includes(route) && init?.method === "PUT"
          ? Promise.resolve(
              new Response(
                JSON.stringify({
                  message: "dux could not write config.toml.",
                  segments: ["dux could not write ", { name: "config.toml", quoted: false }, "."],
                }),
                { status: 500, headers: { "x-dux-reason": "failed" } },
              ),
            )
          : undefined
      const refusal = () =>
        route.includes("macros")
          ? mod.getSnapshot().macrosRefusal
          : mod.getSnapshot().globalEnvRefusal
      if (route.includes("macros")) {
        mod.openMacrosDialog()
        mod.saveMacros(editOf([], [{ name: "X", text: "y", surface: "both" }], null))
      } else {
        mod.openGlobalEnv()
        mod.saveGlobalEnv({ FOO: "edited" })
      }
      await vi.waitFor(() => expect(refusal()).not.toBeNull())
      expect(refusal()).toEqual(["dux could not write ", chip("config.toml"), "."])
    },
  )

  it.each([
    ["/api/v1/macros", "macros were"],
    ["/api/v1/global-env", "global environment variables were"],
  ] as const)(
    "keeps %s's dialog open with dux's sentence and the edits, and adds nothing of its own, when dux could not write the save",
    async (route, what) => {
      const mod = await loadStore()
      const { toast } = await import("sonner")
      answerFor = (url, init) =>
        url.includes(route) && init?.method === "PUT" ? Promise.resolve(notWritten(what)) : undefined
      const macros = route.includes("macros")
      if (macros) {
        mod.openMacrosDialog()
        mod.saveMacros(editOf([], [{ name: "X", text: "y", surface: "both" }], null))
      } else {
        mod.openGlobalEnv()
        mod.saveGlobalEnv({ FOO: "edited" })
      }
      const refusal = () =>
        macros ? mod.getSnapshot().macrosRefusal : mod.getSnapshot().globalEnvRefusal
      await vi.waitFor(() => expect(refusal()).not.toBeNull())
      expect(proseText(refusal()!)).toBe(
        `The ${what} not saved: disk full. Nothing changed; check that config.toml can be written, then save again.`,
      )
      expect(macros ? mod.getSnapshot().macrosDialogOpen : mod.getSnapshot().globalEnvOpen).toBe(true)
      if (macros) expect(draftMacros(mod.getSnapshot().macrosDraft)).toEqual([])
      expect(toast.error).not.toHaveBeenCalled()
      expect(toast.success).not.toHaveBeenCalled()
    },
  )

  it.each(["/api/v1/macros", "/api/v1/global-env"])(
    "keeps %s's dialog open with dux's sentence when the record of the write it took already says it failed",
    async (route) => {
      const mod = await loadStore()
      answerFor = (url, init) =>
        url.includes(route) && init?.method === "PUT"
          ? Promise.resolve(writeRecord("failed", "The save was not written: disk full."))
          : undefined
      const macros = route.includes("macros")
      if (macros) {
        mod.openMacrosDialog()
        mod.saveMacros(editOf([], [{ name: "X", text: "y", surface: "both" }], null))
      } else {
        mod.openGlobalEnv()
        mod.saveGlobalEnv({ FOO: "edited" })
      }
      const saving = () => (macros ? mod.getSnapshot().macrosSaving : mod.getSnapshot().globalEnvSaving)
      await vi.waitFor(() => expect(saving()).toBe(false))
      expect(macros ? mod.getSnapshot().macrosDialogOpen : mod.getSnapshot().globalEnvOpen).toBe(true)
      expect(macros ? mod.getSnapshot().macrosRefusal : mod.getSnapshot().globalEnvRefusal).toBe(
        "The save was not written: disk full.",
      )
    },
  )
})

// dux ends a write's record in a status keyed by the record's id, which reaches
// the browser that asked as well as the answer does.
function writeEnded(
  mod: Awaited<ReturnType<typeof loadStore>>,
  tone: string,
  message: string,
  key = "op-7",
) {
  mod.eventsSocket.onEvent({ event: "status", key, tone, message })
}

describe("a whole-set save whose record already says it failed", () => {
  const routes = [
    ["/api/v1/macros", "Macros"],
    ["/api/v1/global-env", "Global environment"],
  ] as const

  function save(mod: Awaited<ReturnType<typeof loadStore>>, route: string) {
    if (route.includes("macros")) {
      mod.openMacrosDialog()
      mod.saveMacros(editOf([], [{ name: "X", text: "y", surface: "both" }], null))
    } else {
      mod.openGlobalEnv()
      mod.saveGlobalEnv({ FOO: "edited" })
    }
  }

  function leave(mod: Awaited<ReturnType<typeof loadStore>>, route: string) {
    if (route.includes("macros")) {
      mod.closeMacrosDialog()
      mod.openMacrosDialog()
    } else {
      mod.closeGlobalEnv()
      mod.openGlobalEnv()
    }
  }

  it.each(routes)(
    "is told once, in the %s dialog, and dux's status for the same write adds no notice and takes away its busy one",
    async (route) => {
      const mod = await loadStore()
      const { toast } = await import("sonner")
      const held = heldReply()
      answerFor = (url, init) => (url.includes(route) && init?.method === "PUT" ? held.promise : undefined)
      save(mod, route)
      writeEnded(mod, "busy", "Writing config.toml…")
      expect(toast.loading).toHaveBeenCalledTimes(1)
      held.answer(writeRecord("failed", "The save was not written: disk full."))
      const refusal = () =>
        route.includes("macros") ? mod.getSnapshot().macrosRefusal : mod.getSnapshot().globalEnvRefusal
      await vi.waitFor(() => expect(refusal()).toBe("The save was not written: disk full."))
      expect(toast.dismiss).toHaveBeenCalledWith("op-7")
      writeEnded(mod, "error", "The save was not written: disk full.")
      expect(toast.error).not.toHaveBeenCalled()
    },
  )

  it.each(routes)(
    "is told once, in a notice, when the person left the %s dialog, and dux's status for the same write adds none",
    async (route) => {
      const mod = await loadStore()
      const { toast } = await import("sonner")
      const held = heldReply()
      answerFor = (url, init) => (url.includes(route) && init?.method === "PUT" ? held.promise : undefined)
      save(mod, route)
      leave(mod, route)
      held.answer(writeRecord("failed", "The save was not written: disk full."))
      await vi.waitFor(() => expect(toast.error).toHaveBeenCalledTimes(1))
      writeEnded(mod, "error", "The save was not written: disk full.")
      expect(toast.error).toHaveBeenCalledTimes(1)
    },
  )
})

describe("the writes whose failure was told here", () => {
  it("forgets only the oldest once 20 are remembered, so the others are still not told twice", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")
    let next = 0
    answerFor = (url, init) =>
      url.includes("/api/v1/global-env") && init?.method === "PUT"
        ? Promise.resolve(writeRecord("failed", "The save was not written: disk full.", `op-${next}`))
        : undefined
    mod.openGlobalEnv()
    for (next = 1; next <= 21; next += 1) {
      mod.saveGlobalEnv({ FOO: `edited-${next}` })
      await vi.waitFor(() => expect(mod.getSnapshot().globalEnvSaving).toBe(false))
    }
    writeEnded(mod, "error", "The save was not written: disk full.", "op-2")
    expect(toast.error).not.toHaveBeenCalled()
    writeEnded(mod, "error", "The save was not written: disk full.", "op-1")
    expect(toast.error).toHaveBeenCalledTimes(1)
  })
})

describe("a change dux took but has no record of", () => {
  const SAID =
    "dux accepted the change, but could not find its operation record to follow it. dux says how it ends once it is done."
  const unrecorded = () => acceptedWithoutRecord(SAID)

  it.each(["/api/v1/macros", "/api/v1/global-env"])(
    "closes %s's dialog as for an accepted save and shows dux's sentence once, as information",
    async (route) => {
      const mod = await loadStore()
      const { toast } = await import("sonner")
      answerFor = (url, init) =>
        url.includes(route) && init?.method === "PUT" ? Promise.resolve(unrecorded()) : undefined
      const macros = route.includes("macros")
      if (macros) {
        mod.openMacrosDialog()
        mod.saveMacros(editOf([], [{ name: "X", text: "y", surface: "both" }], null))
      } else {
        mod.openGlobalEnv()
        mod.saveGlobalEnv({ FOO: "edited" })
      }
      const open = () => (macros ? mod.getSnapshot().macrosDialogOpen : mod.getSnapshot().globalEnvOpen)
      await vi.waitFor(() => expect(open()).toBe(false))
      expect(toast.info).toHaveBeenCalledTimes(1)
      expect(toastText(vi.mocked(toast.info).mock.calls[0]![0])).toBe(SAID)
      expect(toast.error).not.toHaveBeenCalled()
      expect(toast.success).not.toHaveBeenCalled()
    },
  )

  it("is shown once, as information, for Reload config", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")
    answerFor = (url, init) =>
      url.includes("/api/v1/config/reload") && init?.method === "POST" ? Promise.resolve(unrecorded()) : undefined
    mod.reloadConfig()
    await vi.waitFor(() => expect(toast.info).toHaveBeenCalledTimes(1))
    expect(toastText(vi.mocked(toast.info).mock.calls[0]![0])).toBe(SAID)
    expect(toast.error).not.toHaveBeenCalled()
  })
})

describe("a Preferences write", () => {
  const writes = [
    ["the settings", "/api/v1/config/settings", (m: Awaited<ReturnType<typeof loadStore>>) => m.saveSettings({ ui: { copy_on_select: true } })],
    ["the instance identity", "/api/v1/config/instance-identity", (m: Awaited<ReturnType<typeof loadStore>>) => m.setInstanceIdentity({ title: "prod dux" })],
    ["the GitHub integration", "/api/v1/ui/toggle-github-integration", (m: Awaited<ReturnType<typeof loadStore>>) => m.toggleGithubIntegration()],
  ] as const

  it.each(writes)(
    "tells a write of %s whose record already failed in one notice, which dux's status for it does not repeat",
    async (_what, route, write) => {
      const mod = await loadStore()
      const { toast } = await import("sonner")
      answerFor = (url) =>
        url.includes(route) ? Promise.resolve(writeRecord("failed", "The settings were not saved: disk full.")) : undefined
      expect(await write(mod)).toBeNull()
      expect(toast.error).toHaveBeenCalledTimes(1)
      writeEnded(mod, "error", "The settings were not saved: disk full.")
      expect(toast.error).toHaveBeenCalledTimes(1)
    },
  )

  it.each(writes)(
    "shows dux's sentence once, as information, for a write of %s dux took with no record",
    async (_what, route, write) => {
      const mod = await loadStore()
      const { toast } = await import("sonner")
      answerFor = (url) =>
        url.includes(route) ? Promise.resolve(acceptedWithoutRecord("dux accepted the change.")) : undefined
      expect(await write(mod)).toEqual({ kind: "unrecorded", said: "dux accepted the change." })
      expect(toast.info).toHaveBeenCalledTimes(1)
      expect(toastText(vi.mocked(toast.info).mock.calls[0]![0])).toBe("dux accepted the change.")
    },
  )
})

const switches = [
  ["the Changes pane", "/api/v1/ui/changes-pane", (m: Awaited<ReturnType<typeof loadStore>>) => void m.setChangesPaneVisibility(false)],
  ["the terminal-keys bar", "/api/v1/config/settings", (m: Awaited<ReturnType<typeof loadStore>>) => void m.setAccessoryBarVisibility(false)],
  ["the agent sort", "/api/v1/ui/agent-sort", (m: Awaited<ReturnType<typeof loadStore>>) => m.setAgentSort("name")],
  ["hiding finished pull requests", "/api/v1/ui/toggle-hide-finished-pull-requests", (m: Awaited<ReturnType<typeof loadStore>>) => m.toggleHideFinishedPullRequests()],
] as const

describe("a switch whose record already failed", () => {
  it.each(switches)(
    "is told for %s in one notice, which dux's status for it does not repeat",
    async (_what, route, flip) => {
      const mod = await loadStore()
      const { toast } = await import("sonner")
      answerFor = (url) =>
        url.includes(route) ? Promise.resolve(writeRecord("failed", "The setting was not saved: disk full.")) : undefined
      flip(mod)
      await vi.waitFor(() => expect(toast.error).toHaveBeenCalledTimes(1))
      expect(toastText(vi.mocked(toast.error).mock.calls[0]![0])).toBe(
        "The setting was not saved: disk full.",
      )
      writeEnded(mod, "error", "The setting was not saved: disk full.")
      expect(toast.error).toHaveBeenCalledTimes(1)
    },
  )
})

describe("a switch dux took with no record", () => {
  it.each(switches)("shows dux's sentence once, as information, for %s", async (_what, route, flip) => {
    const mod = await loadStore()
    const { toast } = await import("sonner")
    answerFor = (url) =>
      url.includes(route)
        ? Promise.resolve(acceptedWithoutRecord("dux accepted the change."))
        : undefined
    flip(mod)
    await vi.waitFor(() => expect(toast.info).toHaveBeenCalledTimes(1))
    expect(toastText(vi.mocked(toast.info).mock.calls[0]![0])).toBe("dux accepted the change.")
    expect(toast.error).not.toHaveBeenCalled()
  })
})

describe("Reload config", () => {
  // dux answers a reload with its record as it stands when the reload starts,
  // so a reload that fails ends in dux's status for that record.
  it("tells a reload dux took that then fails once, by dux's status for its record", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")
    answerFor = (url, init) =>
      url.includes("/api/v1/config/reload") && init?.method === "POST"
        ? Promise.resolve(writeRecord("running", "Reloading the config."))
        : undefined
    mod.reloadConfig()
    await vi.waitFor(() =>
      expect(fetchMock.mock.calls.some(([url]) => String(url).includes("/api/v1/config/reload"))).toBe(true),
    )
    await new Promise((settled) => setTimeout(settled, 50))
    writeEnded(mod, "error", "dux could not reload the config: a bad line.")
    expect(toast.error).toHaveBeenCalledTimes(1)
    expect(toastText(vi.mocked(toast.error).mock.calls[0]![0])).toBe(
      "dux could not reload the config: a bad line.",
    )
    expect(toast.dismiss).not.toHaveBeenCalledWith("op-7")
  })

  it.each([
    ["is still running", () => writeRecord("running", "Reloading the config.")],
    ["is done", () => new Response(null, { status: 200 })],
  ])("adds no notice of its own to a reload that %s, whose end dux tells", async (_how, answered) => {
    const mod = await loadStore()
    const { toast } = await import("sonner")
    answerFor = (url, init) =>
      url.includes("/api/v1/config/reload") && init?.method === "POST" ? Promise.resolve(answered()) : undefined
    mod.reloadConfig()
    await new Promise((settled) => setTimeout(settled, 50))
    expect(toast.error).not.toHaveBeenCalled()
    expect(toast.info).not.toHaveBeenCalled()
    expect(toast.success).not.toHaveBeenCalled()
  })

  it("tells a reload dux refused in a notice with dux's sentence", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")
    answerFor = (url, init) =>
      url.includes("/api/v1/config/reload") && init?.method === "POST"
        ? Promise.resolve(
            duxAnswer(409, { "x-dux-reason": "in-the-way" }, ["dux is writing the config; reload again in a moment."]),
          )
        : undefined
    mod.reloadConfig()
    await vi.waitFor(() => expect(toast.error).toHaveBeenCalledTimes(1))
    expect(toastText(vi.mocked(toast.error).mock.calls[0]![0])).toBe(
      "dux is writing the config; reload again in a moment.",
    )
  })
})

describe("store macros commands", () => {
  // A macro goes to the pane its control belongs to, which each mounted pane
  // publishes under its pty id. `registerPaneMacroTarget` is pulled from the
  // SAME module graph the dynamically imported store uses (vi.resetModules() in
  // beforeEach forks a fresh graph), so a static import would write to a
  // different, unobserved module instance.
  async function fakePane(
    ptyId: string,
    opts: { owner?: boolean; compose?: boolean; reconnecting?: boolean } = {},
  ): Promise<{ sent: Uint8Array[]; inserted: string[] }> {
    const sent: Uint8Array[] = []
    const inserted: string[] = []
    const owner = opts.owner ?? true
    const { registerPaneMacroTarget } = await import("./paneMacroTarget")
    registerPaneMacroTarget(ptyId, {
      takeoverCard: !owner,
      send: owner
        ? (b) => {
            if (opts.reconnecting) return false
            sent.push(b)
            return true
          }
        : null,
      compose: opts.compose
        ? { insert: (text) => inserted.push(text), target: () => null }
        : null,
      typingSurface: () => null,
    })
    return { sent, inserted }
  }

  const agentTab = (tabId: string): SelectedTarget => ({
    kind: "agent",
    sessionId: "s1",
    tabId,
  })

  it("runMacro writes the macro payload to its target pane's socket", async () => {
    bootstrapMacros = [{ name: "Greet", text: "hello\nworld", surface: "both" }]
    const mod = await loadStore()
    const pane = await fakePane("s1")
    expect(mod.runMacro("Greet", agentTab("s1"))).toBe("pty")
    expect(pane.sent).toHaveLength(1)
    // The bytes match the newline→Alt+Enter transform exactly.
    expect(Array.from(pane.sent[0])).toEqual(
      Array.from(macroPayloadBytes("hello\nworld")),
    )
  })

  it("runMacro types into its own pane when two panes are mounted", async () => {
    bootstrapMacros = [{ name: "Greet", text: "hi", surface: "both" }]
    const mod = await loadStore()
    const mine = await fakePane("s1")
    // Mounted after, so the one a "last mounted" rule would have picked.
    const other = await fakePane("t1")
    mod.runMacro("Greet", agentTab("s1"))
    expect(mine.sent).toHaveLength(1)
    expect(other.sent).toHaveLength(0)
    mod.runMacro("Greet", { kind: "terminal", terminalId: "t1" } as SelectedTarget)
    expect(other.sent).toHaveLength(1)
    expect(mine.sent).toHaveLength(1)
  })

  it("runMacro refuses out loud, sending nothing, when its pane is not the owner", async () => {
    // Against a pty nobody drives, a write would claim it: a macro must never
    // be how a terminal changes hands.
    bootstrapMacros = [{ name: "Greet", text: "hi", surface: "both" }]
    const mod = await loadStore()
    const watcher = await fakePane("s1", { owner: false })
    const owner = await fakePane("t1")
    const { toast } = await import("sonner")
    expect(mod.runMacro("Greet", agentTab("s1"))).toBe("none")
    expect(watcher.sent).toHaveLength(0)
    expect(owner.sent).toHaveLength(0)
    expect(toast.warning).toHaveBeenCalledWith(
      "The macro was not sent: this page is not driving this terminal. Take over to send macros.",
      expect.anything(),
    )
  })

  it("runMacro refuses out loud when its pane's socket is reconnecting", async () => {
    bootstrapMacros = [{ name: "Greet", text: "hi", surface: "both" }]
    const mod = await loadStore()
    const pane = await fakePane("s1", { reconnecting: true })
    const { toast } = await import("sonner")
    expect(mod.runMacro("Greet", agentTab("s1"))).toBe("none")
    expect(pane.sent).toHaveLength(0)
    expect(toast.warning).toHaveBeenCalledWith(
      "The macro was not sent: this terminal is reconnecting, and nothing was sent to it. Pick the macro again once it is back.",
      expect.anything(),
    )
  })

  it("runMacro refuses out loud when no pane for its target is mounted", async () => {
    bootstrapMacros = [{ name: "Greet", text: "hi", surface: "both" }]
    const mod = await loadStore()
    const other = await fakePane("t1")
    const { toast } = await import("sonner")
    expect(mod.runMacro("Greet", agentTab("s1"))).toBe("none")
    expect(other.sent).toHaveLength(0)
    expect(toast.warning).toHaveBeenCalledWith(
      "The macro was not sent: this terminal is not open on this page. Open it, then pick the macro again.",
      expect.anything(),
    )
  })

  it("runMacro ignores an unknown macro name", async () => {
    bootstrapMacros = [{ name: "Greet", text: "hi", surface: "both" }]
    const mod = await loadStore()
    const pane = await fakePane("s1")
    expect(mod.runMacro("Nope", agentTab("s1"))).toBe("none")
    expect(pane.sent).toHaveLength(0)
  })

  // The compose-bar routing: while the compose bar is the rendered typing
  // surface, a picked macro is a DRAFT INSERT, never a wire write. The RAW text
  // goes to the draft verbatim (newlines included: the compose Send path owns
  // the newline→keystroke transform later), and the PTY receives NOTHING.
  it("runMacro routes the raw macro text into its pane's compose draft, PTY untouched", async () => {
    bootstrapMacros = [{ name: "Greet", text: "hello\nworld", surface: "both" }]
    const mod = await loadStore()
    const pane = await fakePane("s1", { compose: true })
    expect(mod.runMacro("Greet", agentTab("s1"))).toBe("compose")
    expect(pane.inserted).toEqual(["hello\nworld"])
    expect(pane.sent).toHaveLength(0)
  })

  it("runMacro resolves the compose draft for its target, not another pane's", async () => {
    bootstrapMacros = [{ name: "Greet", text: "hi", surface: "both" }]
    const mod = await loadStore()
    const mine = await fakePane("s1")
    const other = await fakePane("t1", { compose: true })
    expect(mod.runMacro("Greet", agentTab("s1"))).toBe("pty")
    expect(mine.sent).toHaveLength(1)
    expect(other.inserted).toHaveLength(0)
  })

  it("saveMacros PUTs the FULL ordered entries with the version it read, closes once dux saved, and stays open on a stale refusal", async () => {
    bootstrapMacrosVersion = "v1"
    const mod = await loadStore()
    mod.openMacrosDialog()

    const edited: MacroView[] = [
      { name: "Build", text: "cargo build --release", surface: "terminal" },
      { name: "Review", text: "review this", surface: "agent" },
      { name: "New", text: "added", surface: "both" },
    ]
    mod.saveMacros(editOf([], edited, "v1"))

    expect(fetchMock).toHaveBeenLastCalledWith(
      "/api/v1/macros",
      expect.objectContaining({
        method: "PUT",
        body: JSON.stringify({ entries: edited, version: "v1" }),
      }),
    )
    const call = fetchMock.mock.calls.find(
      (c) => String(c[0]) === "/api/v1/macros",
    )
    const sent = (JSON.parse((call?.[1] as RequestInit).body as string) as {
      entries: MacroView[]
    }).entries
    expect(sent.map((m) => m.name)).toEqual(["Build", "Review", "New"])
    expect(mod.getSnapshot().macrosSaving).toBe(true)
    expect(mod.getSnapshot().macrosDialogOpen).toBe(true)
    await vi.waitFor(() => expect(mod.getSnapshot().macrosDialogOpen).toBe(false))
    expect(mod.getSnapshot().macrosSaving).toBe(false)

    // The list changed after the dialog read it: the dialog stays open with a
    // sentence saying what each way out does to the edits it holds.
    staleMacrosPut = true
    mod.openMacrosDialog()
    const epoch = mod.getSnapshot().macrosDraftEpoch
    mod.saveMacros(editOf([], edited, "v1", 1))
    await vi.waitFor(() => expect(mod.getSnapshot().macrosSaving).toBe(false))
    expect(mod.getSnapshot().macrosDialogOpen).toBe(true)
    expect(mod.getSnapshot().macrosConflict).toBe(
      "The macro list changed after this dialog read it, so nothing was saved. Reload macros shows the list as it is now and drops your edits. Keep editing keeps them, but saving them is refused until you reload.",
    )
    expect(mod.getSnapshot().macrosRefusal).toBeNull()
    // The edits on screen are the dialog's own: nothing reseeds it.
    expect(mod.getSnapshot().macrosDraftEpoch).toBe(epoch)

    // Reloading reseeds the draft and its version from the server's list.
    staleMacrosPut = false
    bootstrapMacros = [{ name: "Shell", text: "dux macros add", surface: "both" }]
    bootstrapMacrosVersion = "v2"
    await mod.reloadMacrosDraft()
    expect(mod.getSnapshot().macrosConflict).toBeNull()
    expect(draftMacros(mod.getSnapshot().macrosDraft)).toEqual(bootstrapMacros)
    expect(mod.getSnapshot().macrosDraft?.version).toBe("v2")
  })

  it("saveMacros sends one save while dux has it", async () => {
    const mod = await loadStore()
    let answer = () => {}
    holdMacrosPut = new Promise<void>((resolve) => {
      answer = resolve
    })
    mod.openMacrosDialog()
    fetchMock.mockClear()
    const edit = editOf([], [{ name: "X", text: "y", surface: "both" }], null)
    mod.saveMacros(edit)
    mod.saveMacros(edit)
    answer()
    await vi.waitFor(() => expect(mod.getSnapshot().macrosDialogOpen).toBe(false))
    expect(fetchMock.mock.calls.filter((c) => String(c[0]) === "/api/v1/macros")).toHaveLength(1)
  })

  it.each([
    ["no answer comes", false, "Could not reach the server."],
    [
      "the app's own time limit runs out",
      true,
      "The server did not answer within 15 seconds, so it is not known whether this was done. Look before trying it again.",
    ],
  ] as const)("saveMacros keeps the dialog open with the reason when %s", async (_how, waits, said) => {
    const mod = await loadStore()
    answerFor = (url, init) => {
      if (!url.includes("/api/v1/macros") || init?.method !== "PUT") return undefined
      if (!waits) return Promise.reject(new TypeError("Failed to fetch"))
      // As a browser does, a request the app gives up on rejects.
      return new Promise<Response>((_resolve, reject) =>
        init.signal?.addEventListener("abort", () =>
          reject(new DOMException("The operation was aborted.", "AbortError")),
        ),
      )
    }
    const edit = editOf([], [{ name: "X", text: "y", surface: "both" }], null)
    if (waits) vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] })
    try {
      mod.openMacrosDialog()
      mod.saveMacros(edit)
      if (waits) await vi.advanceTimersByTimeAsync(15_000)
      await vi.waitFor(() => expect(mod.getSnapshot().macrosSaving).toBe(false))
    } finally {
      vi.useRealTimers()
    }
    expect(mod.getSnapshot().macrosDialogOpen).toBe(true)
    expect(mod.getSnapshot().macrosRefusal).toBe(said)
    expect(draftMacros(mod.getSnapshot().macrosDraft)).toEqual([])
  })

  it("saveMacros keeps the dialog open with dux's reason when dux refuses the edits", async () => {
    bootstrapMacrosVersion = "v1"
    bootstrapMacros = [{ name: "Review", text: "review this", surface: "agent" }]
    failMacrosPut = true
    const mod = await loadStore()
    const { toast } = await import("sonner")
    mod.openMacrosDialog()

    const edited = editOf(bootstrapMacros, [{ name: "Review", text: "edited", surface: "agent" }], "v1")
    mod.saveMacros(edited)
    await vi.waitFor(() => expect(mod.getSnapshot().macrosSaving).toBe(false))
    expect(mod.getSnapshot().macrosDialogOpen).toBe(true)
    expect(mod.getSnapshot().macrosRefusal).toBe("macros rejected")
    expect(mod.getSnapshot().macrosConflict).toBeNull()
    expect(toast.error).not.toHaveBeenCalledWith("macros rejected", expect.anything())
  })

  // dux tells the browser that asked that it saved, in a status of its own.
  it.each([
    ["saved", () => reply(200, { version: "v2" })],
    ["is still writing", () => writeRecord("running", "dux is still writing the macros.")],
  ] as const)(
    "adds no notice of its own to a save dux %s after the person left, and leaves the dialog opened since alone",
    async (_answer, answered) => {
      bootstrapMacrosVersion = "v1"
      const mod = await loadStore()
      const { toast } = await import("sonner")
      const held = heldReply()
      answerFor = (url, init) =>
        url.includes("/api/v1/macros") && init?.method === "PUT" ? held.promise : undefined
      mod.openMacrosDialog()
      mod.saveMacros(editOf([], [{ name: "Old", text: "earlier", surface: "both" }], "v1"))
      mod.closeMacrosDialog()
      mod.openMacrosDialog()
      const current = mod.getSnapshot().macrosDraft
      held.answer(answered())
      await new Promise((settled) => setTimeout(settled, 50))
      expect(toast.success).not.toHaveBeenCalled()
      expect(toast.info).not.toHaveBeenCalled()
      expect(mod.getSnapshot().macrosDialogOpen).toBe(true)
      expect(mod.getSnapshot().macrosDraft).toBe(current)
    },
  )

  it.each([
    ["refused", true, false, "error", "macros rejected"],
    [
      "refused as changed underneath",
      false,
      true,
      "warning",
      "The macro list changed after its dialog read it, so your edits were not saved. Open Macros to edit the list as it is now.",
    ],
  ] as const)(
    "tells a save dux %s after the person left in a notice, once, and leaves the dialog opened since alone",
    async (_answer, fails, stale, level, said) => {
      bootstrapMacrosVersion = "v1"
      const mod = await loadStore()
      const { toast } = await import("sonner")
      let answer = () => {}
      holdMacrosPut = new Promise<void>((resolve) => {
        answer = resolve
      })
      failMacrosPut = fails
      staleMacrosPut = stale
      mod.openMacrosDialog()
      mod.saveMacros(editOf([], [{ name: "Old", text: "earlier", surface: "both" }], "v1"))
      mod.closeMacrosDialog()
      mod.openMacrosDialog()
      const current = mod.getSnapshot().macrosDraft
      const epoch = mod.getSnapshot().macrosDraftEpoch
      expect(mod.getSnapshot().macrosSaving).toBe(false)
      answer()
      await vi.waitFor(() => expect(toast[level]).toHaveBeenCalledWith(said, expect.anything()))
      expect(vi.mocked(toast[level]).mock.calls.filter((call) => call[0] === said)).toHaveLength(1)
      expect(mod.getSnapshot().macrosDialogOpen).toBe(true)
      expect(mod.getSnapshot().macrosDraft).toBe(current)
      expect(mod.getSnapshot().macrosDraftEpoch).toBe(epoch)
      expect(mod.getSnapshot().macrosConflict).toBeNull()
      expect(mod.getSnapshot().macrosRefusal).toBeNull()
    },
  )

  it("edits set aside by Back come back by every way of opening the dialog, until a discard", async () => {
    bootstrapMacrosVersion = "v1"
    bootstrapMacros = [{ name: "Review", text: "review this", surface: "agent" }]
    const mod = await loadStore()
    const { toast } = await import("sonner")
    mod.openMacrosDialog()

    const edited = editOf(bootstrapMacros, [{ name: "Review", text: "edited", surface: "agent" }], "v1")
    mod.setAsideMacrosDraft(edited, 1)
    expect(mod.getSnapshot().macrosDialogOpen).toBe(false)
    expect(toast.info).toHaveBeenCalledWith(
      "The Macros dialog closed with 1 unsaved change, and nothing was saved. Restore reopens it with them.",
      expect.objectContaining({ id: "macros-set-aside", duration: Infinity }),
    )

    mod.restoreSetAsideMacros()
    expect(mod.getSnapshot().macrosDialogOpen).toBe(true)
    expect(mod.getSnapshot().macrosDraft).toEqual(edited)

    // The app menu and the picker's Edit macros… footer open on the same
    // edits, and the toast that offered them goes, since they are on screen
    // again.
    mod.setAsideMacrosDraft(edited, 1)
    vi.mocked(toast.dismiss).mockClear()
    mod.openMacrosDialog()
    expect(mod.getSnapshot().macrosDraft).toEqual(edited)
    expect(toast.dismiss).toHaveBeenCalledWith("macros-set-aside")

    // A discard is what drops them.
    mod.closeMacrosDialog()
    mod.openMacrosDialog()
    expect(draftMacros(mod.getSnapshot().macrosDraft)).toEqual(bootstrapMacros)
    expect(mod.getSnapshot().macrosConflict).toBeNull()
  })

  it("says at once when edits it comes back with were made against a list since changed", async () => {
    bootstrapMacrosVersion = "v1"
    bootstrapMacros = [{ name: "Review", text: "review this", surface: "agent" }]
    const mod = await loadStore()
    mod.openMacrosDialog()
    const edited = editOf(bootstrapMacros, [{ name: "Review", text: "edited", surface: "agent" }], "v0")
    mod.setAsideMacrosDraft(edited, 1)
    mod.openMacrosDialog()
    expect(mod.getSnapshot().macrosDraft).toEqual(edited)
    expect(mod.getSnapshot().macrosConflict).toContain("changed elsewhere")
  })

  it("saveMacros refuses (no PUT, error toast, dialog stays open) when bootstrap is null", async () => {
    failBootstrap = true
    const mod = await loadStoreNoBootstrap()
    const { toast } = await import("sonner")
    mod.openMacrosDialog()

    // The shared module-level fetch double accumulates calls across tests; clear
    // it so a PUT here can only come from THIS save.
    fetchMock.mockClear()

    // A wholesale update_macros from an empty/unknown base would destroy the
    // server's macros, so the save must be refused while bootstrap is unloaded.
    mod.saveMacros(editOf([], [{ name: "X", text: "y", surface: "both" }], null))

    const putCall = fetchMock.mock.calls.find(
      (c) => String(c[0]) === "/api/v1/macros",
    )
    expect(putCall).toBeUndefined()
    expect(toast.error).toHaveBeenCalled()
    expect(mod.getSnapshot().macrosDialogOpen).toBe(true)
  })
})

// Preferences sets aside on Back the way the Macros dialog does, so its store
// half is pinned beside the macros one.
describe("Preferences edits set aside by Back", () => {
  it("come back with the next opening, by any route, and the toast that offered them goes", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")
    mod.openCustomizeWebapp()

    const draft = { values: { "server.title": "renamed" }, saved: { "server.title": "dux" } }
    mod.setAsidePreferencesDraft(draft, 1, true)
    expect(mod.getSnapshot().customizeWebappOpen).toBe(false)
    expect(toast.info).toHaveBeenCalledWith(
      "Preferences closed with 1 unsaved change, and nothing was saved. Restore reopens it with them. The password fields were cleared; they are never kept.",
      expect.objectContaining({ id: "preferences-set-aside", duration: Infinity }),
    )

    vi.mocked(toast.dismiss).mockClear()
    mod.openCustomizeWebapp("network")
    expect(mod.getSnapshot().customizeWebappDraft).toEqual(draft)
    expect(mod.getSnapshot().customizeWebappTopic).toBe("network")
    expect(toast.dismiss).toHaveBeenCalledWith("preferences-set-aside")

    // Taken once: closing without a Back drops them.
    mod.closeCustomizeWebapp()
    mod.openCustomizeWebapp()
    expect(mod.getSnapshot().customizeWebappDraft).toBeNull()
  })
  it("Restore reopens on the first topic that holds a restored edit", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")
    mod.openCustomizeWebapp()
    vi.mocked(toast.info).mockClear()
    mod.setAsidePreferencesDraft(
      {
        values: { "ui.auto_reopen_agents": true, "ui.copy_on_select": false },
        saved: { "ui.auto_reopen_agents": false, "ui.copy_on_select": true },
      },
      2,
      false,
    )
    const options = vi.mocked(toast.info).mock.calls.at(-1)![1] as {
      action: { props: { onClick: () => void } }
    }
    options.action.props.onClick()
    expect(mod.getSnapshot().customizeWebappTopic).toBe("typing")
  })
  it("an opening that names no topic lands where Restore would", async () => {
    const mod = await loadStore()
    mod.openCustomizeWebapp()
    mod.setAsidePreferencesDraft(
      { values: { "ui.copy_on_select": false }, saved: { "ui.copy_on_select": true } },
      1,
      false,
    )
    mod.openCustomizeWebapp()
    expect(mod.getSnapshot().customizeWebappTopic).toBe("typing")
  })
})

describe("store config editor save", () => {
  const SAVED = "Saved config.toml. Run “Reload config” to apply it."

  function holdWrite() {
    const held = heldReply()
    let writes = 0
    answerFor = (url, init) => {
      if (!url.includes("/api/v1/config/raw")) return undefined
      if (init?.method !== "PUT") return Promise.resolve(reply(200, { content: "[ui]\n", token: "t1" }))
      writes += 1
      return held.promise
    }
    return { answer: held.answer, writes: () => writes }
  }

  it("sends one write while dux has it, and closes with its notice once dux saved", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")
    const write = holdWrite()
    mod.openConfigEditor()
    await vi.waitFor(() => expect(mod.getSnapshot().configEditorLoading).toBe(false))
    mod.saveConfigEditor("[ui]\ntheme = 1\n")
    mod.saveConfigEditor("[ui]\ntheme = 1\n")
    expect(mod.getSnapshot().configEditorSaving).toBe(true)
    await vi.waitFor(() => expect(write.writes()).toBe(1))
    write.answer(reply(200))
    await vi.waitFor(() => expect(mod.getSnapshot().configEditorOpen).toBe(false))
    expect(mod.getSnapshot().configEditorSaving).toBe(false)
    expect(write.writes()).toBe(1)
    expect(toast.success).toHaveBeenCalledWith(SAVED, expect.anything())
  })

  // An edit dux will not make, as dux answers it: its sentence, with no names.
  const refused = () =>
    new Response(JSON.stringify({ error: "refused", message: "TOML parse error at line 1" }), {
      status: 422,
      headers: { "content-type": "application/json", "x-dux-reason": "refused" },
    })

  const NOT_WRITTEN = [
    "dux could not write ",
    chip("config.toml"),
    ": disk full. Nothing was saved; check that the file and its folder can be written, then save again.",
  ]
  const notWrittenFile = () => duxAnswer(500, { "x-dux-reason": "failed" }, NOT_WRITTEN)

  it.each([
    ["refuses the edit", refused, "TOML parse error at line 1"],
    ["could not write the file", notWrittenFile, NOT_WRITTEN],
    [
      "was sent no token",
      () =>
        duxAnswer(400, { "x-dux-reason": "invalid", "x-dux-field": "token" }, [
          "The save carried no proof of what the editor read. Open the editor again.",
        ]),
      ["The save carried no proof of what the editor read. Open the editor again."],
    ],
    [
      "finds the file too large",
      () => duxAnswer(413, { "x-dux-reason": "too-large" }, ["The file is too large to save."]),
      ["The file is too large to save."],
    ],
  ] as const)("keeps the editor open with dux's sentence, its names as chips, when dux %s, and frees its Save", async (_how, answered, said) => {
    const mod = await loadStore()
    const write = holdWrite()
    mod.openConfigEditor()
    await vi.waitFor(() => expect(mod.getSnapshot().configEditorLoading).toBe(false))
    mod.saveConfigEditor("[ui\n")
    write.answer(answered())
    await vi.waitFor(() => expect(mod.getSnapshot().configEditorSaving).toBe(false))
    expect(mod.getSnapshot().configEditorOpen).toBe(true)
    expect(mod.getSnapshot().configEditorError).toEqual(said)
  })

  it("tells a write dux could not make after the person left in a notice that keeps the file as a chip", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")
    const write = holdWrite()
    mod.openConfigEditor()
    await vi.waitFor(() => expect(mod.getSnapshot().configEditorLoading).toBe(false))
    mod.saveConfigEditor("[ui]\ntheme = 1\n")
    await vi.waitFor(() => expect(write.writes()).toBe(1))
    mod.closeConfigEditor()
    write.answer(notWrittenFile())
    await vi.waitFor(() => expect(toast.error).toHaveBeenCalledTimes(1))
    const body = vi.mocked(toast.error).mock.calls[0]![0]
    expect(toastText(body)).toBe(proseText(NOT_WRITTEN))
    expect(toastChips(body)).toEqual(["config.toml"])
  })

  it("keeps the editor open with its read error, the file as a chip, when dux could not read it", async () => {
    const said = [
      "dux could not read ",
      chip("config.toml"),
      ": permission denied. Check that the file can be read, then open the editor again.",
    ]
    answerFor = (url) =>
      url.includes("/api/v1/config/raw")
        ? Promise.resolve(duxAnswer(500, { "x-dux-reason": "failed" }, said))
        : undefined
    const mod = await loadStore()
    mod.openConfigEditor()
    await vi.waitFor(() => expect(mod.getSnapshot().configEditorLoading).toBe(false))
    expect(mod.getSnapshot().configEditorError).toEqual(said)
  })

  it.each([
    ["saved", () => reply(200), "success", SAVED],
    ["refused", refused, "error", "TOML parse error at line 1"],
  ] as const)(
    "tells a write dux %s after the person left in a notice, once, and leaves the editor opened since alone",
    async (_answer, answered, level, said) => {
      const mod = await loadStore()
      const { toast } = await import("sonner")
      const write = holdWrite()
      mod.openConfigEditor()
      await vi.waitFor(() => expect(mod.getSnapshot().configEditorLoading).toBe(false))
      mod.saveConfigEditor("[ui]\ntheme = 1\n")
      await vi.waitFor(() => expect(write.writes()).toBe(1))
      mod.closeConfigEditor()
      mod.openConfigEditor()
      await vi.waitFor(() => expect(mod.getSnapshot().configEditorLoading).toBe(false))
      expect(mod.getSnapshot().configEditorSaving).toBe(false)
      write.answer(answered())
      await vi.waitFor(() => expect(toast[level]).toHaveBeenCalledWith(said, expect.anything()))
      expect(vi.mocked(toast[level]).mock.calls.filter((call) => call[0] === said)).toHaveLength(1)
      expect(mod.getSnapshot().configEditorOpen).toBe(true)
      expect(mod.getSnapshot().configEditorError).toBeNull()
    },
  )

  it("tells a write refused because the file changed on disk after the person left, with the file as a chip and nothing about the editor they left", async () => {
    const mod = await loadStore()
    const { toast } = await import("sonner")
    const write = holdWrite()
    mod.openConfigEditor()
    await vi.waitFor(() => expect(mod.getSnapshot().configEditorLoading).toBe(false))
    mod.saveConfigEditor("[ui]\ntheme = 1\n")
    await vi.waitFor(() => expect(write.writes()).toBe(1))
    mod.closeConfigEditor()
    mod.openConfigEditor()
    await vi.waitFor(() => expect(mod.getSnapshot().configEditorLoading).toBe(false))
    write.answer(
      duxAnswer(409, { "x-dux-reason": "changed", "x-dux-subject": "config-file" }, [
        "config.toml changed on disk since you opened it (a `dux config set`, a blocked address, or another editor), and saving would undo that change, so nothing was saved. Reload the file to see it as it is now (your edits here are discarded), or keep editing and copy what you need first.",
      ]),
    )
    await vi.waitFor(() => expect(toast.warning).toHaveBeenCalledTimes(1))
    const body = vi.mocked(toast.warning).mock.calls[0]![0]
    expect(toastText(body)).toBe(
      "config.toml changed on disk after its editor read it, so your edits were not saved. Open the config editor to edit the file as it is now.",
    )
    expect(toastChips(body)).toEqual(["config.toml"])
    expect(mod.getSnapshot().configEditorOpen).toBe(true)
    expect(mod.getSnapshot().configEditorConflict).toBeNull()
  })
})
