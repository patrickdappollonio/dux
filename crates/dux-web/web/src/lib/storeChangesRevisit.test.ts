import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

// Loaded once at collection before any window stub exists so module parse cost
// stays outside the first test's timeout; each test imports a fresh store after
// `vi.resetModules`.
import "./store"

import type { ChangedFileView } from "./types"
import { FakeWebSocket } from "@/test/fakeWebSocket"
import { stubRoutedFetch } from "@/test/routedFetch"

interface Recorded {
  url: string
  method: string
}

let calls: Recorded[] = []
let windowListeners = new Map<string, Set<() => void>>()
let documentListeners = new Map<string, Set<() => void>>()
let visibilityState: "visible" | "hidden" = "visible"

function emitWindow(type: string): void {
  for (const fn of [...(windowListeners.get(type) ?? [])]) fn()
}

function emitDocument(type: string): void {
  for (const fn of [...(documentListeners.get(type) ?? [])]) fn()
}

function makeFile(path: string): ChangedFileView {
  return { status: "M", path, additions: 1, deletions: 0, binary: false }
}

function okJson(body: unknown) {
  return {
    ok: true,
    status: 200,
    json: async () => body,
    text: async () => JSON.stringify(body),
    headers: { get: () => null },
  } as unknown as Response
}

let nextChangesBody: {
  rev: number
  staged: ChangedFileView[]
  unstaged: ChangedFileView[]
} = { rev: 1, staged: [], unstaged: [makeFile("a.txt")] }

const defaultFetch = async (url: string, init?: { method?: string }) => {
  const u = String(url)
  const method = init?.method ?? "GET"
  calls.push({ url: u, method })
  if (u.includes("/api/v1/auth/status")) {
    return okJson({ password_set: false, required_here: false, signed_in: false })
  }
  if (u.includes("/api/v1/workspace")) {
    return okJson({
      projects: [{ id: "p1", name: "Repo", path: "/tmp/p1" }],
      sessions: [
        {
          id: "s1",
          slot_tab_id: "s1-slot",
          provider: "claude",
          status: "detached",
          auto_reopen_enabled: false,
          workspace: {
            kind: "managed",
            project_id: "p1",
            branch_name: "feat",
            initial_branch: "feat",
            branch_provenance: "created",
            source_branch: "main",
            worktree_path: "/tmp/s1",
            worktree_label: "/tmp/s1",
            worktree_missing: false,
            quiet_reason: "",
            no_branch_checked_out: false,
            conversation_resumes: true,
          },
        },
      ],
      terminals: [],
      sidebar: { groups: [], agentless_start: null },
    })
  }
  if (u.includes("/git/refresh-changes")) {
    return { ok: true, status: 200, text: async () => "" } as unknown as Response
  }
  if (u.includes("/changes")) {
    return okJson(nextChangesBody)
  }
  return okJson({})
}

const fetchMock = vi.fn(defaultFetch)

beforeEach(() => {
  calls = []
  fetchMock.mockReset()
  fetchMock.mockImplementation(defaultFetch)
  windowListeners = new Map()
  documentListeners = new Map()
  visibilityState = "visible"
  nextChangesBody = { rev: 1, staged: [], unstaged: [makeFile("a.txt")] }
  vi.stubGlobal("location", { host: "localhost:0", protocol: "http:" })
  vi.stubGlobal("localStorage", {
    getItem: () => null,
    setItem: () => {},
    removeItem: () => {},
  })
  vi.stubGlobal("window", {
    addEventListener: (type: string, fn: () => void) => {
      const set = windowListeners.get(type) ?? new Set()
      set.add(fn)
      windowListeners.set(type, set)
    },
    removeEventListener: (type: string, fn: () => void) => {
      windowListeners.get(type)?.delete(fn)
    },
  })
  vi.stubGlobal("document", {
    get visibilityState() {
      return visibilityState
    },
    addEventListener: (type: string, fn: () => void) => {
      const set = documentListeners.get(type) ?? new Set()
      set.add(fn)
      documentListeners.set(type, set)
    },
    removeEventListener: (type: string, fn: () => void) => {
      documentListeners.get(type)?.delete(fn)
    },
  })
  vi.stubGlobal("history", { go: () => {} })
  vi.stubGlobal("WebSocket", FakeWebSocket)
  vi.stubGlobal("fetch", fetchMock)
  vi.resetModules()
})

afterEach(async () => {
  const store = await import("./store")
  store.eventsSocket.dispose()
  vi.unstubAllGlobals()
})

// Waits for the workspace too: a selection made before it lands is checked
// against it, and the default workspace has the agent `s1` the tests select.
async function loadStore() {
  const mod = await import("./store")
  await vi.waitFor(() => {
    expect(mod.getSnapshot().spine).not.toBeNull()
  })
  return mod
}

const flush = () => new Promise((r) => setTimeout(r, 0))

function refreshCalls(): Recorded[] {
  return calls.filter((c) => c.url.includes("/git/refresh-changes"))
}

function changesGets(): Recorded[] {
  return calls.filter((c) => /\/sessions\/[^/]+\/changes$/.test(c.url))
}

describe("changes refresh on page return", () => {
  it("refreshes when the page becomes visible and only refetches when a newer rev arrives", async () => {
    const mod = await loadStore()
    mod.selectSession("s1")
    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.phase).toBe("loaded")
    })
    const beforeSlice = mod.getSnapshot().changes
    calls = []

    visibilityState = "visible"
    emitDocument("visibilitychange")

    await vi.waitFor(() => {
      expect(refreshCalls()).toEqual([
        { url: "/api/v1/sessions/s1/git/refresh-changes", method: "POST" },
      ])
    })

    // Server found no diff on disk (no `session.changes` event): no GET and no
    // loading flicker or re-render.
    await flush()
    expect(changesGets()).toEqual([])
    expect(mod.getSnapshot().changes).toBe(beforeSlice)

    // When the server's refresh does find a change, its `session.changes` event
    // triggers the GET and updates the pane.
    nextChangesBody = {
      rev: 2,
      staged: [],
      unstaged: [makeFile("a.txt"), makeFile("b.txt")],
    }
    mod.eventsSocket.onEvent({ event: "session.changes", id: "s1", rev: 2 })
    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.rev).toBe(2)
    })
    expect(changesGets()).toEqual([
      { url: "/api/v1/sessions/s1/changes", method: "GET" },
    ])
    expect(mod.getSnapshot().changes.unstaged.map((f) => f.path)).toEqual([
      "a.txt",
      "b.txt",
    ])
  })

  it("refreshes when the window regains focus", async () => {
    const mod = await loadStore()
    mod.selectSession("s1")
    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.phase).toBe("loaded")
    })
    calls = []

    emitWindow("focus")

    await vi.waitFor(() => {
      expect(refreshCalls()).toEqual([
        { url: "/api/v1/sessions/s1/git/refresh-changes", method: "POST" },
      ])
    })
  })

  it("does not refresh when the page becomes hidden", async () => {
    const mod = await loadStore()
    mod.selectSession("s1")
    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.phase).toBe("loaded")
    })
    calls = []

    visibilityState = "hidden"
    emitDocument("visibilitychange")
    await flush()

    expect(refreshCalls()).toEqual([])
    expect(changesGets()).toEqual([])
  })

  it("coalesces back-to-back visibilitychange and focus into one request", async () => {
    const mod = await loadStore()
    mod.selectSession("s1")
    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.phase).toBe("loaded")
    })
    calls = []

    let release: () => void = () => {}
    const hold = new Promise<void>((resolve) => {
      release = resolve
    })
    const refresh = stubRoutedFetch((url) => url.includes("/git/refresh-changes"), fetchMock)
    refresh.mockImplementationOnce(async (url: string, init?: { method?: string }) => {
      calls.push({ url: String(url), method: init?.method ?? "GET" })
      await hold
      return { ok: true, status: 200, text: async () => "" } as unknown as Response
    })

    visibilityState = "visible"
    emitDocument("visibilitychange")
    emitWindow("focus")
    await flush()

    expect(refreshCalls()).toHaveLength(1)
    release()
    await flush()
  })

  it("does not refresh when no agent is selected or the agent's workspace is quiet", async () => {
    const mod = await loadStore()
    mod.selectSession(null)
    calls = []

    emitDocument("visibilitychange")
    emitWindow("focus")
    await flush()
    expect(refreshCalls()).toEqual([])

    // Seed a spine with a plain-folder standalone agent (quiet), a missing
    // managed working copy (quiet), and a standalone git repo (active).
    mod.eventsSocket.onEvent({
      event: "workspace",
      rev: 1,
      workspace: {
        projects: [{ id: "p1", name: "Repo", path: "/tmp/p1" }],
        sessions: [
          {
            id: "sa-plain",
            slot_tab_id: "sa-plain-slot",
            provider: "claude",
            status: "detached",
            auto_reopen_enabled: false,
            workspace: {
              kind: "folder",
              folder_path: "/tmp/plain",
              created_by_dux: false,
              folder_label: "/tmp/plain",
              repo_status: "no_repo",
              quiet_reason: "This folder has no git repository.",
            },
          },
          {
            id: "s-missing",
            slot_tab_id: "s-missing-slot",
            provider: "claude",
            status: "detached",
            auto_reopen_enabled: false,
            workspace: {
              kind: "managed",
              project_id: "p1",
              branch_name: "feat",
              initial_branch: "feat",
              branch_provenance: "created",
              source_branch: "main",
              worktree_path: "/tmp/wt",
              worktree_label: "/tmp/wt",
              worktree_missing: true,
              quiet_reason: "The working copy at /tmp/wt no longer exists on disk.",
              no_branch_checked_out: false,
              conversation_resumes: true,
            },
          },
          {
            id: "sa-repo",
            slot_tab_id: "sa-repo-slot",
            provider: "claude",
            status: "detached",
            auto_reopen_enabled: false,
            workspace: {
              kind: "folder",
              folder_path: "/tmp/repo",
              created_by_dux: false,
              folder_label: "/tmp/repo",
              repo_status: "working_repo",
              quiet_reason: "",
            },
          },
        ],
        terminals: [],
        sidebar: { groups: [], agentless_start: null },
      },
    })

    mod.selectSession("sa-plain")
    await flush()
    calls = []
    emitWindow("focus")
    emitDocument("visibilitychange")
    await flush()
    expect(refreshCalls()).toEqual([])

    mod.selectSession("s-missing")
    await flush()
    calls = []
    emitWindow("focus")
    await flush()
    expect(refreshCalls()).toEqual([])

    mod.selectSession("sa-repo")
    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.phase).toBe("loaded")
    })
    calls = []
    emitWindow("focus")
    await vi.waitFor(() => {
      expect(refreshCalls()).toEqual([
        { url: "/api/v1/sessions/sa-repo/git/refresh-changes", method: "POST" },
      ])
    })
  })

  it("does not refresh while offline", async () => {
    const mod = await loadStore()
    mod.selectSession("s1")
    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.phase).toBe("loaded")
    })
    mod.eventsSocket.onConn("closed")
    expect(mod.getSnapshot().offline).toBe(true)
    calls = []

    emitWindow("focus")
    emitDocument("visibilitychange")
    await flush()

    expect(refreshCalls()).toEqual([])
  })

  it("self-heals an error slice on return even if no event arrives", async () => {
    const mod = await loadStore()
    const changesGet = stubRoutedFetch((url) => url.includes("/changes"), fetchMock)
    changesGet.mockImplementationOnce(async (url: string, init?: { method?: string }) => {
      calls.push({ url: String(url), method: init?.method ?? "GET" })
      return {
        ok: false,
        status: 500,
        text: async () => "temporary error",
        headers: { get: () => null },
      } as unknown as Response
    })
    mod.selectSession("s1")
    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.phase).toBe("error")
    })
    calls = []

    emitWindow("focus")

    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.phase).toBe("loaded")
    })
    expect(refreshCalls()).toHaveLength(1)
    expect(changesGets()).toHaveLength(1)
  })
})
