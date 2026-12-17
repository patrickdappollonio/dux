// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

// Loaded once at collection, where no test timeout applies. Its first load is
// by far the slowest step in the file; left to the first test, a busy machine
// pushes that test past its timeout. Every test still imports its own fresh
// instance after `vi.resetModules`. Under jsdom there is a window, so this
// instance boots for real; its app socket is stopped at once, or it would keep
// reconnecting on real timers into the tests' fakes.
import { eventsSocket as collectionSocket } from "./store"
collectionSocket.dispose()

import type { Bootstrap } from "./bootstrapApi"
import type { Spine } from "./workspaceApi"
import { FakeWebSocket } from "@/test/fakeWebSocket"

// Drives the real store's spine-apply path under jsdom and asserts the browser-tab
// "needs attention" chrome: a `(N) ` count prefix on the document title. The pure
// count/format helpers are unit-tested in attention.test.ts; this proves the store
// actually wires the live spine → refreshAttentionChrome → document.title. The
// canvas-composited favicon dot and its blink are covered in
// favicon.dom.test.tsx, which fakes the 2D context jsdom lacks.

const BASE_TITLE = "workbench"

function makeBootstrap(overrides: Partial<Bootstrap> = {}): Bootstrap {
  return {
    available_providers: ["claude", "codex"],
    macros: [],
    welcome_tips: ["tip one"],
    dux_version: "v1.2.3",
    randomize_agent_names_by_default: false,
    gh_available: false,
    pr_banner_position: "top",
    agent_scrollback_lines: 10000,
    show_changes_pane: true,
    always_show_tab_strip: false,
    global_env: {},
    status_clear_seconds: 6,
    title: BASE_TITLE,
    ...overrides,
  }
}

function makeSpine(overrides: Partial<Spine> = {}): Spine {
  return {
    projects: [],
    sessions: [],
    sidebar: { groups: [], agentless_start: null },
    ...overrides,
  }
}

function session(
  id: string,
  needsAttention: boolean,
  failedUnseen = false,
): Spine["sessions"][number] {
  return {
    id,
    workspace: {
      kind: "managed",
      project_id: "p1",
      branch_name: "",
      initial_branch: "",
      branch_provenance: "created",
      source_branch: "",
      worktree_path: "",
    },
    terminals: [],
    tabs: [],
    needs_attention: needsAttention,
    turn_failed_unseen: failedUnseen,
  } as unknown as Spine["sessions"][number]
}

let bootstrapBody: Bootstrap = makeBootstrap()
let spineBody: Spine = makeSpine()

const fetchMock = vi.fn(async (url: string) => {
  // The public status route answers as every dux does: no password here.
  if (String(url).includes("/api/v1/auth/status")) {
    return new Response(
      JSON.stringify({ password_set: false, required_here: false, signed_in: false }),
      { status: 200, headers: { "content-type": "application/json" } },
    )
  }
  const u = String(url)
  if (u.includes("/api/v1/bootstrap")) {
    return {
      ok: true,
      status: 200,
      json: async () => bootstrapBody,
      text: async () => "",
      headers: { get: () => null },
    } as unknown as Response
  }
  if (u.includes("/api/v1/workspace")) {
    return {
      ok: true,
      status: 200,
      json: async () => spineBody,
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
})

beforeEach(() => {
  bootstrapBody = makeBootstrap()
  spineBody = makeSpine()
  vi.spyOn(console, "warn").mockImplementation(() => {})
  vi.stubGlobal("localStorage", {
    getItem: () => null,
    setItem: () => {},
    removeItem: () => {},
  })
  vi.stubGlobal("WebSocket", FakeWebSocket)
  vi.stubGlobal("fetch", fetchMock)
  document.head.innerHTML = ""
  // The surface is read from the hash at store boot, so every test starts on
  // the ordinary workspace address unless it says otherwise.
  window.location.hash = ""
  vi.resetModules()
})

// `vi.resetModules` gives the next test a fresh store but does not stop this
// one: its app socket would keep reconnecting on real timers, and every socket
// and request it makes would land on the next test's fakes.
afterEach(async () => {
  const store = await import("./store")
  store.eventsSocket.dispose()
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
  vi.doUnmock("./favicon")
  document.head.innerHTML = ""
})

async function loadStore() {
  const mod = await import("./store")
  await vi.waitFor(() => {
    expect(mod.getSnapshot().spine).not.toBeNull()
  })
  return mod
}

async function pushSpine(
  mod: Awaited<ReturnType<typeof loadStore>>,
  body: Spine,
): Promise<void> {
  const prev = mod.getSnapshot().spine
  spineBody = body
  mod.eventsSocket.onEvent({ event: "sessions.changed" })
  await vi.waitFor(() => {
    expect(mod.getSnapshot().spine).not.toBe(prev)
  })
}

describe("store attention chrome (browser-tab count)", () => {
  it("leaves the title bare when no agent needs attention", async () => {
    spineBody = makeSpine({ sessions: [session("s1", false)] })
    await loadStore()
    expect(document.title).toBe(BASE_TITLE)
  })

  it("prefixes the count when an agent needs attention, and clears it again", async () => {
    spineBody = makeSpine({ sessions: [session("s1", false)] })
    const mod = await loadStore()
    expect(document.title).toBe(BASE_TITLE)

    await pushSpine(mod, makeSpine({ sessions: [session("s1", true)] }))
    expect(document.title).toBe(`(1) ${BASE_TITLE}`)

    await pushSpine(mod, makeSpine({ sessions: [session("s1", false)] }))
    expect(document.title).toBe(BASE_TITLE)
  })

  it("shows no count and no favicon dot while the attention indicator is off", async () => {
    // The server stops flagging agents once the setting is off, but a live
    // toggle can land before the spine that drops the flags; the setting wins.
    bootstrapBody = makeBootstrap({ attention_indicator: false })
    spineBody = makeSpine({ sessions: [session("s1", true)] })
    const getContext = vi.spyOn(HTMLCanvasElement.prototype, "getContext")
    await loadStore()
    expect(document.title).toBe(BASE_TITLE)
    const links = Array.from(document.querySelectorAll("link[rel='icon']"))
    expect(links).toHaveLength(1)
    expect(links[0].getAttribute("href")).toBe("/favicon.png")
    expect(getContext).not.toHaveBeenCalled()
  })

  it("never counts in the standalone editor tab, however many agents are flagged", async () => {
    // The editor tab is not the thing needing attention, so its title names the
    // editor and never grows a "(N) " prefix. These sessions have no name to show.
    window.location.hash = "#/editor/agent/s1"
    spineBody = makeSpine({ sessions: [session("s1", true), session("s2", true)] })
    const mod = await loadStore()
    expect(mod.getSnapshot().standaloneEditor).toBe(true)
    expect(document.title).toBe(`Editor — ${BASE_TITLE}`)

    await pushSpine(
      mod,
      makeSpine({ sessions: [session("s1", true), session("s2", true)] }),
    )
    expect(document.title).toBe(`Editor — ${BASE_TITLE}`)
  })

  it("hands the favicon the call of the agents: a failure, needs-you over it, nothing when none", async () => {
    const applyAttentionFavicon = vi.fn()
    vi.doMock("./favicon", async (importOriginal) => ({
      ...(await importOriginal<typeof import("./favicon")>()),
      applyAttentionFavicon,
    }))
    spineBody = makeSpine({ sessions: [session("s1", false, true)] })
    const mod = await loadStore()
    expect(document.title).toBe(`(1) ${BASE_TITLE}`)
    expect(applyAttentionFavicon.mock.lastCall?.[1]).toBe("failed")

    await pushSpine(
      mod,
      makeSpine({ sessions: [session("s1", false, true), session("s2", true)] }),
    )
    expect(applyAttentionFavicon.mock.lastCall?.[1]).toBe("needs_you")

    await pushSpine(mod, makeSpine({ sessions: [session("s1", false)] }))
    expect(applyAttentionFavicon.mock.lastCall?.[1]).toBeNull()
  })

  it("draws no failure dot while the attention indicator is off", async () => {
    // A failure counts as one already looked at, like a needs-you flag.
    bootstrapBody = makeBootstrap({ attention_indicator: false })
    spineBody = makeSpine({ sessions: [session("s1", false, true)] })
    const getContext = vi.spyOn(HTMLCanvasElement.prototype, "getContext")
    await loadStore()
    expect(document.title).toBe(BASE_TITLE)
    expect(document.querySelector("link[rel='icon']")?.getAttribute("href")).toBe("/favicon.png")
    expect(getContext).not.toHaveBeenCalled()
  })
})
