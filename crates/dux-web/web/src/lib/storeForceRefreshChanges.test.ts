import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

// Loaded once at collection, where no test timeout applies and, with no window
// stubbed yet, the store boots nothing. Its first load is by far the slowest
// step in the file; left to the first test, a busy machine pushes that test
// past its timeout. Every test still imports its own fresh instance after
// `vi.resetModules`.
import "./store"
import { chip } from "./prose"
import { duxAnswer } from "@/test/duxAnswer"
import { FakeWebSocket } from "@/test/fakeWebSocket"
import { stubRoutedFetch } from "@/test/routedFetch"

// The Changes pane's "Refresh changes" action. The important property is that it
// FORCES a recompute server-side before it re-reads: the plain `refreshChanges()`
// only re-GETs, and the server answers a GET from its cache, so a file the user
// changed from a terminal would not appear and the menu item would look like it
// worked while changing nothing.

const toastSuccess = vi.fn()
vi.mock("sonner", () => ({
  toast: Object.assign(vi.fn(), {
    success: (...args: unknown[]) => toastSuccess(...args),
    error: vi.fn(),
    warning: vi.fn(),
    info: vi.fn(),
    loading: vi.fn(),
    dismiss: vi.fn(),
  }),
}))

interface Recorded {
  url: string
  method: string
}

let calls: Recorded[] = []

function changedFile(path: string) {
  return { status: " M", path, additions: 1, deletions: 0, binary: false }
}

function okJson(body: unknown) {
  return {
    ok: true,
    status: 200,
    json: async () => body,
    text: async () => JSON.stringify(body),
    headers: { get: () => null },
  }
}

const fetchMock = vi.fn(async (url: string, init?: { method?: string }) => {
  const u = String(url)
  calls.push({ url: u, method: init?.method ?? "GET" })
  if (u.includes("/git/refresh-changes")) {
    return { ok: true, status: 200, text: async () => "" } as unknown as Response
  }
  if (u.includes("/git/discard")) {
    return okJson({ deleted: 1 }) as unknown as Response
  }
  if (u.includes("/changes/children")) {
    return okJson({
      dir: "build",
      side: "unstaged",
      children: [changedFile("build/out.js")],
    }) as unknown as Response
  }
  if (u.includes("/changes")) {
    return okJson({ rev: 7, staged: [], unstaged: [] }) as unknown as Response
  }
  throw new Error(`unexpected fetch: ${u}`)
})

beforeEach(() => {
  calls = []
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
  const exp = await import("./changesExpansion")
  exp.resetExpansionsForTests()
  vi.unstubAllGlobals()
})

async function loadStore() {
  const mod = await import("./store")
  await vi.waitFor(() => {
    expect(mod.getSnapshot().booted).toBe(true)
  })
  return mod
}

describe("forceRefreshChanges", () => {
  it("POSTs the forcing route before it re-GETs the changed files", async () => {
    const mod = await loadStore()
    mod.selectSession("s1")
    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.phase).toBe("loaded")
    })
    calls = []

    await mod.forceRefreshChanges()
    await vi.waitFor(() => {
      expect(calls.length).toBeGreaterThanOrEqual(2)
    })

    expect(calls[0]).toEqual({
      url: "/api/v1/sessions/s1/git/refresh-changes",
      method: "POST",
    })
    expect(calls[1].url).toBe("/api/v1/sessions/s1/changes")
    expect(calls[1].method).toBe("GET")
  })

  // The `await` in front of the POST is the whole point of the function, and
  // asserting the ORDER the two requests were STARTED cannot see it: a
  // fire-and-forget POST starts in exactly the same order. So hold the POST open
  // and prove the re-read has not begun, which is the property that matters. A
  // GET issued while the recompute is still running is answered from the very
  // cache this action exists to bypass, and hands back the stale answer.
  it("does not re-read until the forcing POST has answered", async () => {
    const mod = await loadStore()
    mod.selectSession("s1")
    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.phase).toBe("loaded")
    })
    calls = []

    let releasePost: () => void = () => {}
    const postAnswered = new Promise<void>((resolve) => {
      releasePost = resolve
    })
    fetchMock.mockImplementationOnce(async (url: string) => {
      calls.push({ url: String(url), method: "POST" })
      await postAnswered
      return {
        ok: true,
        status: 200,
        text: async () => "",
      } as unknown as Response
    })

    const inFlight = mod.forceRefreshChanges()
    // Drain the microtask queue and one macrotask turn. A fire-and-forget
    // implementation has issued its GET well before this point.
    await Promise.resolve()
    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(calls.map((c) => c.url)).toEqual([
      "/api/v1/sessions/s1/git/refresh-changes",
    ])

    releasePost()
    await inFlight
    await vi.waitFor(() => {
      expect(calls.some((c) => c.url.endsWith("/changes"))).toBe(true)
    })
  })

  // The whole list re-renders with its own counts, which is the big and
  // unmistakable change a confirmation is not owed for.
  it("raises no toast: the list re-renders with its own counts", async () => {
    const mod = await loadStore()
    mod.selectSession("s1")
    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.phase).toBe("loaded")
    })
    calls = []
    toastSuccess.mockClear()
    const queue = stubRoutedFetch(
      (url) => url.includes("/git/refresh-changes") || url.includes("/changes"),
      fetchMock,
    )
    queue.mockImplementationOnce(async (url: string) => {
      calls.push({ url: String(url), method: "POST" })
      return {
        ok: true,
        status: 200,
        text: async () => "",
      } as unknown as Response
    })
    queue.mockImplementationOnce(async (url: string) => {
      calls.push({ url: String(url), method: "GET" })
      return okJson({
        rev: 8,
        staged: [changedFile("a.txt")],
        unstaged: [changedFile("b.txt"), changedFile("c.txt")],
      }) as unknown as Response
    })

    await mod.forceRefreshChanges()

    expect(toastSuccess).not.toHaveBeenCalled()
    const slice = mod.getSnapshot().changes
    expect(slice.phase).toBe("loaded")
  })

  it("says nothing when the forcing POST failed", async () => {
    const mod = await loadStore()
    mod.selectSession("s1")
    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.phase).toBe("loaded")
    })
    toastSuccess.mockClear()
    fetchMock.mockImplementationOnce(async () => {
      return {
        ok: false,
        status: 500,
        text: async () => "git exploded",
      } as unknown as Response
    })

    await expect(mod.forceRefreshChanges()).rejects.toThrow(/git exploded/)

    expect(toastSuccess).not.toHaveBeenCalled()
  })

  it("does nothing when no session is selected", async () => {
    const mod = await loadStore()
    mod.selectSession(null)
    calls = []
    await mod.forceRefreshChanges()
    expect(calls).toEqual([])
  })

  it("still re-reads when the forcing POST fails, and reports the failure", async () => {
    const mod = await loadStore()
    mod.selectSession("s1")
    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.phase).toBe("loaded")
    })
    calls = []
    fetchMock.mockImplementationOnce(async (url: string) => {
      calls.push({ url: String(url), method: "POST" })
      return {
        ok: false,
        status: 500,
        text: async () => "git exploded",
      } as unknown as Response
    })

    await expect(mod.forceRefreshChanges()).rejects.toThrow(/git exploded/)
    await vi.waitFor(() => {
      expect(calls.some((c) => c.url.endsWith("/changes"))).toBe(true)
    })
  })

  it("refreshes opened folders in git mode on Refresh and on Discard", async () => {
    const mod = await loadStore()
    const exp = await import("./changesExpansion")
    mod.selectSession("s1")
    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.phase).toBe("loaded")
    })
    exp.toggleFolder("s1", "unstaged", {
      status: "??",
      path: "build",
      additions: 0,
      deletions: 0,
      binary: false,
      diff_excluded: false,
      kind: "directory",
      file_count: 1,
    })
    await vi.waitFor(() => {
      expect(calls.some((c) => c.url.includes("/changes/children"))).toBe(true)
    })

    // Refresh brings opened git folders up to date.
    calls = []
    await mod.forceRefreshChanges()
    await vi.waitFor(() => {
      expect(
        calls.some(
          (c) => c.method === "GET" && c.url.includes("/changes/children?dir=build&side=unstaged"),
        ),
      ).toBe(true)
    })

    // Discarding a file inside an opened git folder brings that parent folder up to date.
    calls = []
    await mod.discardFile("s1", {
      status: "??",
      path: "build/out.js",
      additions: 1,
      deletions: 0,
      binary: false,
      diff_excluded: false,
    })
    await vi.waitFor(() => {
      expect(
        calls.some(
          (c) => c.method === "GET" && c.url.includes("/changes/children?dir=build&side=unstaged"),
        ),
      ).toBe(true)
    })
  })

  it("skips re-reading changes and opened folders if the agent is deselected during the POST", async () => {
    const mod = await loadStore()
    const exp = await import("./changesExpansion")
    mod.selectSession("s1")
    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.phase).toBe("loaded")
    })
    exp.toggleFolder("s1", "unstaged", {
      status: "??",
      path: "build",
      additions: 0,
      deletions: 0,
      binary: false,
      diff_excluded: false,
      kind: "directory",
      file_count: 1,
    })
    await vi.waitFor(() => {
      expect(calls.some((c) => c.url.includes("/changes/children"))).toBe(true)
    })
    calls = []

    let releasePost: () => void = () => {}
    const postAnswered = new Promise<void>((resolve) => {
      releasePost = resolve
    })
    fetchMock.mockImplementationOnce(async (url: string) => {
      calls.push({ url: String(url), method: "POST" })
      await postAnswered
      return {
        ok: true,
        status: 200,
        text: async () => "",
      } as unknown as Response
    })

    const inFlight = mod.forceRefreshChanges()
    await Promise.resolve()
    mod.selectSession(null)
    releasePost()
    await inFlight
    await Promise.resolve()
    await new Promise((resolve) => setTimeout(resolve, 0))

    expect(calls).toEqual([
      { url: "/api/v1/sessions/s1/git/refresh-changes", method: "POST" },
    ])
  })

  it("shows 422 refused and 409 in-the-way from refresh-changes in the pane without re-reading", async () => {
    const mod = await loadStore()
    mod.selectSession("s1")
    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.phase).toBe("loaded")
    })

    const quiet = [chip("~/plain"), " is not a git repository."]
    calls = []
    fetchMock.mockImplementationOnce(async (url: string) => {
      calls.push({ url: String(url), method: "POST" })
      return duxAnswer(422, { "x-dux-reason": "refused" }, quiet)
    })
    await mod.forceRefreshChanges()
    expect(mod.getSnapshot().changes).toMatchObject({
      phase: "error",
      errorKind: "refused",
      error: quiet,
    })
    expect(calls).toEqual([{ url: "/api/v1/sessions/s1/git/refresh-changes", method: "POST" }])

    const deleting = ["Agent ", chip("s1"), " is being deleted."]
    calls = []
    fetchMock.mockImplementationOnce(async (url: string) => {
      calls.push({ url: String(url), method: "POST" })
      return duxAnswer(409, { "x-dux-reason": "in-the-way", "x-dux-operation": "op-1" }, deleting)
    })
    await mod.forceRefreshChanges()
    expect(mod.getSnapshot().changes).toMatchObject({
      phase: "error",
      errorKind: "in-the-way",
      error: deleting,
    })
    expect(calls).toEqual([{ url: "/api/v1/sessions/s1/git/refresh-changes", method: "POST" }])
  })
})
