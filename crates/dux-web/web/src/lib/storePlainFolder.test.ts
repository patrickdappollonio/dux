import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import "./store"

import { FakeWebSocket } from "@/test/fakeWebSocket"

function jsonResponse(body: unknown, status = 200) {
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => body,
    text: async () => JSON.stringify(body),
    headers: { get: () => "application/json" },
  } as unknown as Response
}

function makePlainSession(id: string) {
  return {
    id,
    slot_tab_id: `${id}-slot`,
    title: id,
    provider: "claude",
    status: "active",
    tabs: [],
    has_output: false,
    working: false,
    typing: false,
    needs_attention: false,
    created_at: "",
    updated_at: "",
    auto_reopen_enabled: false,
    workspace: {
      kind: "folder",
      folder_path: `/data/dux/agents/${id}`,
      folder_label: `/data/dux/agents/${id}`,
      created_by_dux: true,
      repo_status: "no_repo",
      quiet_reason: "This folder has no git repository, so there are no changes to show.",
    },
  }
}

let showChangesPaneBootstrap = true
let changesFetches: string[] = []
let childrenFetches: string[] = []
let refreshPosts: string[] = []
let nestedDiskChildren = [
  {
    status: "?",
    path: "data/nested/deep.txt",
    additions: 1,
    deletions: 0,
    binary: false,
    diff_excluded: false,
  },
]
let visibilityState: "visible" | "hidden" = "visible"
let documentListeners = new Map<string, Set<() => void>>()

function emitDocument(type: string): void {
  for (const fn of [...(documentListeners.get(type) ?? [])]) fn()
}

function makeGitSession(id: string) {
  return {
    id,
    slot_tab_id: `${id}-slot`,
    title: id,
    provider: "claude",
    status: "active",
    tabs: [],
    has_output: false,
    working: false,
    typing: false,
    needs_attention: false,
    created_at: "",
    updated_at: "",
    auto_reopen_enabled: false,
    workspace: {
      kind: "managed",
      project_id: "p1",
      branch_name: "feat",
      initial_branch: "feat",
      branch_provenance: "created",
      source_branch: "main",
      worktree_path: `/tmp/${id}`,
      worktree_label: `/tmp/${id}`,
      worktree_missing: false,
      quiet_reason: "",
      no_branch_checked_out: false,
      conversation_resumes: true,
    },
  }
}

const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
  const u = String(url)
  if (u.includes("/api/v1/auth/status")) {
    return jsonResponse({ password_set: false, required_here: false, signed_in: false })
  }
  if (u.includes("/api/v1/bootstrap")) {
    return jsonResponse({
      show_changes_pane: showChangesPaneBootstrap,
      available_providers: ["claude"],
      default_provider: "claude",
      macros: [],
      projects: [],
    })
  }
  if (u.includes("/api/v1/workspace")) {
    return jsonResponse({
      projects: [{ id: "p1", name: "Repo", path: "/tmp/p1" }],
      terminals: [],
      sessions: [makePlainSession("made"), makeGitSession("git-agent")],
      sidebar: { groups: [], agentless_start: null },
    })
  }
  if (u.includes("/changes/children")) {
    childrenFetches.push(u)
    const dir = new URL(u, "http://localhost").searchParams.get("dir")
    if (dir === "data") {
      return jsonResponse({
        dir: "data",
        side: "unstaged",
        children: [
          {
            status: "?",
            path: "data/nested",
            additions: 0,
            deletions: 0,
            binary: false,
            diff_excluded: false,
            kind: "directory",
            fingerprint: "0002",
          },
        ],
      })
    }
    return jsonResponse({
      dir: dir ?? "",
      side: "unstaged",
      children: nestedDiskChildren,
    })
  }
  if (u.includes("/changes") && (!init?.method || init.method === "GET")) {
    changesFetches.push(u)
    return jsonResponse({
      rev: changesFetches.length,
      staged: [],
      unstaged: [
        {
          status: "?",
          path: "data",
          additions: 0,
          deletions: 0,
          binary: false,
          diff_excluded: false,
          kind: "directory",
          fingerprint: "0001",
        },
      ],
    })
  }
  if (u.includes("/git/refresh-changes")) {
    refreshPosts.push(u)
    return jsonResponse({})
  }
  if (u.includes("/api/v1/ui/changes-pane")) {
    return {
      ok: true,
      status: 204,
      json: async () => null,
      text: async () => "",
      headers: { get: () => null },
    } as unknown as Response
  }
  return jsonResponse({})
})

beforeEach(() => {
  showChangesPaneBootstrap = true
  changesFetches = []
  childrenFetches = []
  refreshPosts = []
  nestedDiskChildren = [
    {
      status: "?",
      path: "data/nested/deep.txt",
      additions: 1,
      deletions: 0,
      binary: false,
      diff_excluded: false,
    },
  ]
  visibilityState = "visible"
  documentListeners = new Map()
  vi.stubGlobal("location", { host: "localhost:0", hash: "" })
  vi.stubGlobal("localStorage", {
    getItem: () => null,
    setItem: () => {},
    removeItem: () => {},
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
  vi.stubGlobal("window", {
    addEventListener: () => {},
    removeEventListener: () => {},
    innerWidth: 1400,
    matchMedia: () => ({
      matches: false,
      addEventListener: () => {},
      removeEventListener: () => {},
    }),
  })
  vi.stubGlobal("history", {
    go: () => {},
    pushState: () => {},
    replaceState: () => {},
  })
  vi.stubGlobal("WebSocket", FakeWebSocket)
  vi.stubGlobal("fetch", fetchMock)
  vi.resetModules()
})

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
    expect(mod.getSnapshot().bootstrap).not.toBeNull()
    expect(mod.getSnapshot().spine).not.toBeNull()
  })
  return mod
}

describe("plain-folder Changes pane visibility gating", () => {
  it("hiding the Changes pane unsubscribes and stops reads, and showing it again restarts them", async () => {
    const mod = await loadStore()
    const subSpy = vi.spyOn(mod.eventsSocket, "subscribe")
    const unsubSpy = vi.spyOn(mod.eventsSocket, "unsubscribe")

    mod.selectSession("made")
    await vi.waitFor(() => {
      expect(changesFetches.length).toBe(1)
    })
    expect(subSpy).toHaveBeenCalledWith(["session:made:changes"])

    // Hide the Changes pane: must unsubscribe immediately and never fetch while hidden.
    mod.toggleChangesPane()
    expect(unsubSpy).toHaveBeenCalledWith(["session:made:changes"])
    expect(mod.eventsSocket.topics).not.toContain("session:made:changes")

    // Reconnect / refresh while hidden must not read the plain folder.
    mod.refreshChanges()
    await new Promise((r) => setTimeout(r, 10))
    expect(changesFetches.length).toBe(1)
    expect(refreshPosts.length).toBe(0)

    // Show the Changes pane again: must re-subscribe and fetch the folder.
    mod.toggleChangesPane()
    await vi.waitFor(() => {
      expect(changesFetches.length).toBe(2)
    })
    expect(mod.eventsSocket.topics).toContain("session:made:changes")
  })

  it("never subscribes or reads a plain folder when selected while the Changes pane is already hidden", async () => {
    showChangesPaneBootstrap = false
    const mod = await loadStore()
    const subSpy = vi.spyOn(mod.eventsSocket, "subscribe")

    mod.selectSession("made")
    await new Promise((r) => setTimeout(r, 15))
    expect(subSpy).not.toHaveBeenCalledWith(["session:made:changes"])
    expect(mod.eventsSocket.topics).not.toContain("session:made:changes")
    expect(changesFetches).toEqual([])

    // Showing the pane starts reading.
    mod.showChangesPane()
    await vi.waitFor(() => {
      expect(changesFetches.length).toBe(1)
    })
    expect(mod.eventsSocket.topics).toContain("session:made:changes")
  })

  it("refreshes open plain folders two levels deep for adds, edits, and deletes when session.changes.tick arrives", async () => {
    const mod = await loadStore()
    const exp = await import("./changesExpansion")

    mod.selectSession("made")
    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.phase).toBe("loaded")
    })
    const topDir = mod.getSnapshot().changes.unstaged[0]!
    exp.toggleFolder("made", "unstaged", topDir)
    await vi.waitFor(() => {
      expect(exp.expansionsFor("made").get("unstaged:data")?.children).not.toBeNull()
    })
    const nestedDir = exp.expansionsFor("made").get("unstaged:data")!.children![0]!
    exp.toggleFolder("made", "unstaged", nestedDir)
    await vi.waitFor(() => {
      expect(exp.expansionsFor("made").get("unstaged:data/nested")?.children).toEqual([
        expect.objectContaining({ path: "data/nested/deep.txt", additions: 1 }),
      ])
    })

    // Add a file two levels deep with unchanged top-level listing; only the tick triggers refresh.
    nestedDiskChildren = [
      {
        status: "?",
        path: "data/nested/added.txt",
        additions: 3,
        deletions: 0,
        binary: false,
        diff_excluded: false,
      },
      {
        status: "?",
        path: "data/nested/deep.txt",
        additions: 1,
        deletions: 0,
        binary: false,
        diff_excluded: false,
      },
    ]
    childrenFetches = []
    mod.eventsSocket.onEvent({ event: "session.changes.tick", id: "made" })
    await vi.waitFor(() => {
      expect(exp.expansionsFor("made").get("unstaged:data/nested")?.children).toEqual([
        expect.objectContaining({ path: "data/nested/added.txt", additions: 3 }),
        expect.objectContaining({ path: "data/nested/deep.txt", additions: 1 }),
      ])
    })
    expect(childrenFetches.some((u) => u.includes("dir=data&"))).toBe(true)
    expect(childrenFetches.some((u) => u.includes("dir=data%2Fnested"))).toBe(true)

    // Edit in place two levels deep and verify the updated count lands after the next tick.
    nestedDiskChildren = [
      { ...nestedDiskChildren[0]!, additions: 5 },
      nestedDiskChildren[1]!,
    ]
    mod.eventsSocket.onEvent({ event: "session.changes.tick", id: "made" })
    await vi.waitFor(() => {
      expect(exp.expansionsFor("made").get("unstaged:data/nested")?.children).toEqual([
        expect.objectContaining({ path: "data/nested/added.txt", additions: 5 }),
        expect.objectContaining({ path: "data/nested/deep.txt", additions: 1 }),
      ])
    })

    // Remove the added file two levels deep and verify it disappears after the next tick.
    nestedDiskChildren = [nestedDiskChildren[1]!]
    mod.eventsSocket.onEvent({ event: "session.changes.tick", id: "made" })
    await vi.waitFor(() => {
      expect(exp.expansionsFor("made").get("unstaged:data/nested")?.children).toEqual([
        expect.objectContaining({ path: "data/nested/deep.txt", additions: 1 }),
      ])
    })
  })

  it("unsubscribes and stops reading a plain folder when the browser tab is hidden, and restarts when visible", async () => {
    const mod = await loadStore()
    mod.selectSession("made")
    await vi.waitFor(() => {
      expect(changesFetches.length).toBe(1)
      expect(mod.getSnapshot().changes.phase).toBe("loaded")
    })
    const shown = mod.getSnapshot().changes
    expect(shown.unstaged).toHaveLength(1)
    expect(mod.eventsSocket.topics).toContain("session:made:changes")

    // Tab goes to the background: must unsubscribe and stop reading the plain folder,
    // while the pane keeps what it was showing.
    visibilityState = "hidden"
    emitDocument("visibilitychange")
    expect(mod.eventsSocket.topics).not.toContain("session:made:changes")
    expect(mod.getSnapshot().changes.phase).toBe("loaded")
    expect(mod.getSnapshot().changes.unstaged).toEqual(shown.unstaged)

    // A state update while hidden must not clear the list either.
    mod.showChangesPane()
    expect(mod.getSnapshot().changes.phase).toBe("loaded")
    expect(mod.getSnapshot().changes.unstaged).toEqual(shown.unstaged)

    mod.refreshChanges()
    mod.eventsSocket.onEvent({ event: "session.changes.tick", id: "made" })
    await new Promise((r) => setTimeout(r, 15))
    expect(changesFetches.length).toBe(1)
    expect(childrenFetches).toEqual([])
    expect(refreshPosts).toEqual([])
    expect(mod.getSnapshot().changes.phase).toBe("loaded")

    // Tab becomes visible again: must re-subscribe and read the folder afresh.
    visibilityState = "visible"
    emitDocument("visibilitychange")
    await vi.waitFor(() => {
      expect(changesFetches.length).toBe(2)
    })
    expect(mod.eventsSocket.topics).toContain("session:made:changes")
  })

  it("never subscribes to a plain folder opened in a hidden tab, while a git agent stays subscribed when hidden", async () => {
    visibilityState = "hidden"
    const mod = await loadStore()

    mod.selectSession("made")
    await new Promise((r) => setTimeout(r, 15))
    expect(mod.eventsSocket.topics).not.toContain("session:made:changes")
    expect(changesFetches).toEqual([])

    // Selecting a git agent while hidden keeps it subscribed as before.
    mod.selectSession("git-agent")
    await vi.waitFor(() => {
      expect(changesFetches.length).toBe(1)
    })
    expect(mod.eventsSocket.topics).toContain("session:git-agent:changes")

    // Switching back to the plain folder while still hidden stays unsubscribed until visible.
    mod.selectSession("made")
    await new Promise((r) => setTimeout(r, 15))
    expect(mod.eventsSocket.topics).not.toContain("session:made:changes")
    expect(changesFetches.length).toBe(1)

    visibilityState = "visible"
    emitDocument("visibilitychange")
    await vi.waitFor(() => {
      expect(changesFetches.length).toBe(2)
    })
    expect(mod.eventsSocket.topics).toContain("session:made:changes")
  })

  it("clears the kept list when nothing is selected or the Changes pane is hidden while the tab is hidden", async () => {
    const mod = await loadStore()
    mod.selectSession("made")
    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.phase).toBe("loaded")
    })

    visibilityState = "hidden"
    emitDocument("visibilitychange")
    expect(mod.getSnapshot().changes.phase).toBe("loaded")

    // Clearing selection while hidden drops the old list immediately.
    mod.selectSession(null)
    expect(mod.getSnapshot().selectedSessionId).toBeNull()
    expect(mod.getSnapshot().changes.phase).toBe("idle")
    expect(mod.getSnapshot().changes.unstaged).toEqual([])

    // Hiding the Changes pane while hidden also drops the old list immediately.
    visibilityState = "visible"
    emitDocument("visibilitychange")
    mod.selectSession("made")
    await vi.waitFor(() => {
      expect(mod.getSnapshot().changes.phase).toBe("loaded")
    })
    visibilityState = "hidden"
    emitDocument("visibilitychange")
    expect(mod.getSnapshot().changes.phase).toBe("loaded")
    mod.toggleChangesPane()
    expect(mod.getSnapshot().changes.phase).toBe("idle")
    expect(mod.getSnapshot().changes.unstaged).toEqual([])
  })
})
