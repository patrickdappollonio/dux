import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

// Loaded once at collection, where no test timeout applies and, with no window
// stubbed yet, the store boots nothing. Its first load is by far the slowest
// step in the file; left to the first test, a busy machine pushes that test
// past its timeout. Every test still imports its own fresh instance after
// `vi.resetModules`.
import "./store"

import type { Spine } from "./workspaceApi"

// `store` reads `location`/`localStorage`, registers a `popstate` listener, and
// at module load constructs an `EventsSocket` and fetches bootstrap + spine. Stub
// the minimum so the import succeeds.
//
// The create-focus logic moved off the broadcast ViewModel onto the spine apply
// path (`GET /api/v1/workspace`, refetched on `projects.changed`/`sessions.changed`).
// So these tests drive it by mutating `spineBody` and dispatching a
// `sessions.changed` event, then awaiting the refetch landing in state.

// A session as these tests describe it: a managed agent names its project, a
// standalone agent names the folder it lives in. The two spellings mirror the
// wire, where the workspace is tagged rather than flat.
type TestSession =
  | { id: string; project_id: string; title?: string }
  | { id: string; folder: string }

function makeSpine(sessions: TestSession[], projectIds: string[] = []): Spine {
  return {
    projects: projectIds.map((id) => ({ id, name: id, path: `/p/${id}` })) as Spine["projects"],
    sessions: sessions.map((s) =>
      "folder" in s
        ? {
            id: s.id,
            terminals: [],
            workspace: {
              kind: "folder",
              folder_path: s.folder,
              folder_label: s.folder,
              repo_status: "working_repo",
              quiet_reason: "",
            },
          }
        : { ...s, terminals: [] },
    ) as Spine["sessions"],
    sidebar: { groups: [], agentless_start: null },
  }
}

let spineBody: Spine = makeSpine([])

// The record of the clone's operation, as `GET /api/v1/operations/{id}` reads
// it. A read asked to wait is held while the record runs, the way the server
// holds it, and answered the moment the record ends; a read that does not wait
// answers at once.
type TestRecord = { state: string; created: string[] }
let record: TestRecord = { state: "running", created: [] }
let heldReads: (() => void)[] = []
function setRecord(next: TestRecord) {
  record = next
  if (next.state !== "running") {
    for (const answer of heldReads.splice(0)) answer()
  }
}
function recordReply(): Response {
  const body = JSON.stringify({ id: "op-clone", kind: "project.add", message: "", ...record })
  return {
    ok: true,
    status: 200,
    json: async () => JSON.parse(body),
    text: async () => body,
    headers: { get: () => null },
  } as unknown as Response
}

// The clone's 202, held when a test wants it to land after something else.
let cloneAccepted: Promise<void> | null = null

// The address bar these tests read back. `syncUrl` writes through `history`, so
// the stubs below mirror the write into `hash`: the URL is the source of truth
// for position, and that is what a creation is supposed to move.
let fakeLocation = { host: "localhost:0", pathname: "/", search: "", hash: "" }

const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
  // The public status route answers as every dux does: no password here.
  if (String(url).includes("/api/v1/auth/status")) {
    return new Response(
      JSON.stringify({ password_set: false, required_here: false, signed_in: false }),
      { status: 200, headers: { "content-type": "application/json" } },
    )
  }
  const u = String(url)
  if (u.includes("/api/v1/workspace")) {
    return {
      ok: true,
      status: 200,
      json: async () => spineBody,
      text: async () => "",
      headers: { get: () => null },
    } as unknown as Response
  }
  if (u.endsWith("/api/v1/browse")) {
    return {
      ok: true,
      status: 200,
      json: async () => ({ path: "/home/u", entries: [] }),
      text: async () => "",
      headers: { get: () => null },
    } as unknown as Response
  }
  if (u.includes("/api/v1/operations/op-clone")) {
    if (u.includes("wait_seconds=0") || record.state !== "running") return recordReply()
    return new Promise<Response>((resolve) => heldReads.push(() => resolve(recordReply())))
  }
  if (u.endsWith("/api/v1/projects") && init?.method === "POST") {
    if (cloneAccepted) await cloneAccepted
    return {
      ok: true,
      status: 202,
      json: async () => ({ op_id: "op-clone" }),
      text: async () => JSON.stringify({ op_id: "op-clone" }),
      headers: { get: () => null },
    } as unknown as Response
  }
  // /api/v1/bootstrap and anything else: empty body.
  return {
    ok: true,
    status: 200,
    json: async () => ({}),
    text: async () => "",
    headers: { get: () => null },
  } as unknown as Response
})

class FakeWebSocket {
  onopen: (() => void) | null = null
  onclose: (() => void) | null = null
  onerror: (() => void) | null = null
  onmessage: (() => void) | null = null
  binaryType = ""
  readyState = 1
  close() {}
  send() {}
}

beforeEach(() => {
  spineBody = makeSpine([])
  record = { state: "running", created: [] }
  heldReads = []
  cloneAccepted = null
  fakeLocation = { host: "localhost:0", pathname: "/", search: "", hash: "" }
  vi.stubGlobal("location", fakeLocation)
  vi.stubGlobal("localStorage", {
    getItem: () => null,
    setItem: () => {},
    removeItem: () => {},
  })
  vi.stubGlobal("window", { addEventListener: () => {} })
  vi.stubGlobal("history", {
    go: () => {},
    state: null,
    pushState: (_state: unknown, _title: string, url: string) => {
      fakeLocation.hash = url.startsWith("#") ? url : ""
    },
    replaceState: (_state: unknown, _title: string, url: string) => {
      fakeLocation.hash = url.startsWith("#") ? url : ""
    },
  })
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
    expect(mod.getSnapshot().spine).not.toBeNull()
  })
  return mod
}

// Push a new spine to the store the way the server would: set the body, fire the
// invalidation event, and wait for the refetch to land (the spine reference
// always changes on apply, so this detects application even for unchanged
// content). Returns once `applyWorkspace` (and its focus/prune reconciliation) ran.
async function pushSpine(
  mod: Awaited<ReturnType<typeof loadStore>>,
  sessions: TestSession[],
  projectIds: string[] = [],
): Promise<void> {
  const prev = mod.getSnapshot().spine
  spineBody = makeSpine(sessions, projectIds)
  mod.eventsSocket.onEvent({ event: "sessions.changed" })
  await vi.waitFor(() => {
    expect(mod.getSnapshot().spine).not.toBe(prev)
  })
}

describe("auto-focus the agent this client created", () => {
  it("focuses the new agent when it appears in the next spine", async () => {
    const mod = await loadStore()
    await pushSpine(mod, [{ id: "s1", project_id: "p1" }])
    mod.openCreateAgent("p1")
    mod.submitNameDialog("my-agent")
    const subSpy = vi.spyOn(mod.eventsSocket, "subscribe")
    await pushSpine(mod, [
      { id: "s1", project_id: "p1" },
      { id: "s2", project_id: "p1" },
    ])
    expect(mod.getSnapshot().selectedSessionId).toBe("s2")
    // The URL is the source of truth for position, so the address moved with it.
    expect(fakeLocation.hash).toBe("#/agent/s2")
    // Selecting also subscribes the new session's changed-files topic.
    expect(subSpy).toHaveBeenCalledWith(["session:s2:changes"])
    // The coarse app-wide topics are NOT clobbered by the focus change; the
    // interest set still carries them alongside the new fine topic.
    expect(new Set(mod.eventsSocket.topics)).toEqual(
      new Set(["sessions", "projects", "config", "session:s2:changes"]),
    )
    // The token is consumed so a later spine can't re-fire focus.
    expect(mod.getSnapshot().pendingCreateFocus).toBeNull()
  })

  // A brand-new agent's first tab needs no latch to keep the "Start session"
  // card away while its provider comes up: nothing has failed for it, and a
  // healthy dormant first tab shows the pane, not the card.
  it("focuses the created agent without latching its first tab", async () => {
    const mod = await loadStore()
    await pushSpine(mod, [{ id: "s1", project_id: "p1" }])
    mod.openCreateAgent("p1")
    mod.submitNameDialog("my-agent")
    await pushSpine(mod, [
      { id: "s1", project_id: "p1" },
      { id: "s2", project_id: "p1" },
    ])
    expect(mod.getSnapshot().selectedSessionId).toBe("s2")
    expect(mod.getSnapshot().startedDormantTabs).toEqual([])
  })

  it("stays armed until the agent actually appears", async () => {
    const mod = await loadStore()
    await pushSpine(mod, [{ id: "s1", project_id: "p1" }])
    mod.openCreateAgent("p1")
    mod.submitNameDialog("my-agent")
    // A spine with no new session (creation still in flight) selects nothing.
    await pushSpine(mod, [{ id: "s1", project_id: "p1" }])
    expect(mod.getSnapshot().selectedSessionId).toBeNull()
    expect(mod.getSnapshot().pendingCreateFocus).not.toBeNull()
  })

  it("ignores a new session in another project, then focuses the right one", async () => {
    const mod = await loadStore()
    await pushSpine(mod, [{ id: "s1", project_id: "p1" }])
    mod.openCreateAgent("p1")
    mod.submitNameDialog("my-agent")
    // Another client's agent lands in p2; it must not satisfy our p1 token.
    await pushSpine(mod, [
      { id: "s1", project_id: "p1" },
      { id: "other", project_id: "p2" },
    ])
    expect(mod.getSnapshot().selectedSessionId).toBeNull()
    expect(mod.getSnapshot().pendingCreateFocus).not.toBeNull()
    // Our agent finally appears in p1.
    await pushSpine(mod, [
      { id: "s1", project_id: "p1" },
      { id: "other", project_id: "p2" },
      { id: "mine", project_id: "p1" },
    ])
    expect(mod.getSnapshot().selectedSessionId).toBe("mine")
  })

  it("does not auto-focus a session this client did not create", async () => {
    const mod = await loadStore()
    await pushSpine(mod, [{ id: "s1", project_id: "p1" }])
    // No create was armed on this client; a session created elsewhere arrives.
    await pushSpine(mod, [
      { id: "s1", project_id: "p1" },
      { id: "s2", project_id: "p1" },
    ])
    expect(mod.getSnapshot().selectedSessionId).toBeNull()
  })

  it("drops the pending focus on disconnect", async () => {
    const mod = await loadStore()
    await pushSpine(mod, [{ id: "s1", project_id: "p1" }])
    mod.openCreateAgent("p1")
    mod.submitNameDialog("my-agent")
    mod.eventsSocket.onConn("closed")
    expect(mod.getSnapshot().pendingCreateFocus).toBeNull()
    // After reconnect, the agent appearing must not yank focus (intent voided).
    mod.eventsSocket.onConn("open")
    await pushSpine(mod, [
      { id: "s1", project_id: "p1" },
      { id: "s2", project_id: "p1" },
    ])
    expect(mod.getSnapshot().selectedSessionId).toBeNull()

    // A clone's token names its agent through the operation's record rather
    // than a snapshot, so a dropped connection costs it nothing.
    mod.openCloneProject()
    mod.setCloneProjectUrl("https://example.com/owner/repo.git")
    mod.setCloneProjectPath("/home/u/repo")
    mod.submitCloneProject()
    await vi.waitFor(() => expect(mod.getSnapshot().cloneProject).toBeNull())
    mod.eventsSocket.onConn("closed")
    mod.eventsSocket.onConn("open")
    expect(mod.getSnapshot().pendingCreateFocus).not.toBeNull()
  })

  it("focuses a forked agent, scoped to the source session's project", async () => {
    const mod = await loadStore()
    await pushSpine(mod, [{ id: "s1", project_id: "pA" }])
    mod.openForkAgent("s1")
    mod.submitNameDialog("fork-name")
    await pushSpine(mod, [
      { id: "s1", project_id: "pA" },
      { id: "s1-fork", project_id: "pA" },
    ])
    expect(mod.getSnapshot().selectedSessionId).toBe("s1-fork")
  })

  it("focuses an agent adopted from a managed worktree", async () => {
    const mod = await loadStore()
    await pushSpine(mod, [{ id: "s1", project_id: "p1" }])
    mod.attachWorktree("p1", "/path/to/wt", "adopted")
    await pushSpine(mod, [
      { id: "s1", project_id: "p1" },
      { id: "adopted", project_id: "p1" },
    ])
    expect(mod.getSnapshot().selectedSessionId).toBe("adopted")
  })

  it("a second create supersedes an earlier pending one", async () => {
    const mod = await loadStore()
    await pushSpine(mod, [{ id: "s1", project_id: "p1" }])
    mod.openCreateAgent("p1")
    mod.submitNameDialog("first")
    // Submit a second create (in p2) before either agent appeared: the token is
    // overwritten so the latest create wins focus.
    mod.openCreateAgent("p2")
    mod.submitNameDialog("second")
    expect(mod.getSnapshot().pendingCreateFocus?.scope).toEqual({
      kind: "project",
      projectId: "p2",
    })
    // A session arriving in the superseded project (p1) must NOT be focused.
    await pushSpine(mod, [
      { id: "s1", project_id: "p1" },
      { id: "a1", project_id: "p1" },
    ])
    expect(mod.getSnapshot().selectedSessionId).toBeNull()
    // The current target project (p2) gets the focus when its agent appears.
    await pushSpine(mod, [
      { id: "s1", project_id: "p1" },
      { id: "a1", project_id: "p1" },
      { id: "a2", project_id: "p2" },
    ])
    expect(mod.getSnapshot().selectedSessionId).toBe("a2")
  })

  it("forces the owning project open so the new agent is visible", async () => {
    const mod = await loadStore()
    await pushSpine(mod, [{ id: "s1", project_id: "p1" }])
    // The user had collapsed p1 (a project that already has agents).
    mod.setProjectOpen("p1", false)
    expect(mod.getSnapshot().projectOpen.p1).toBe(false)
    mod.openCreateAgent("p1")
    mod.submitNameDialog("my-agent")
    await pushSpine(mod, [
      { id: "s1", project_id: "p1" },
      { id: "s2", project_id: "p1" },
    ])
    expect(mod.getSnapshot().selectedSessionId).toBe("s2")
    // Creating under the collapsed project re-opens it so the selected row shows.
    expect(mod.getSnapshot().projectOpen.p1).toBe(true)
  })

  it("focuses an agent created from a PR", async () => {
    const mod = await loadStore()
    await pushSpine(mod, [{ id: "s1", project_id: "p1" }])
    mod.openCreateAgentFromPr("p1")
    mod.setCreateAgentPrInput("#123")
    // Empty name lets the server fall back to the PR head branch.
    mod.submitNameDialog("")
    await pushSpine(mod, [
      { id: "s1", project_id: "p1" },
      { id: "pr-agent", project_id: "p1" },
    ])
    expect(mod.getSnapshot().selectedSessionId).toBe("pr-agent")
  })

  it("clears the pending focus when the create reports an error", async () => {
    const mod = await loadStore()
    await pushSpine(mod, [{ id: "s1", project_id: "p1" }])
    mod.openCreateAgent("p1")
    mod.submitNameDialog("my-agent")
    // The async agent launch fails, surfaced as an error-toned status event.
    mod.eventsSocket.onEvent({
      event: "status",
      tone: "error",
      message: "Agent launch failed",
    })
    expect(mod.getSnapshot().pendingCreateFocus).toBeNull()
    // A later unrelated session in the same project must NOT be auto-focused.
    await pushSpine(mod, [
      { id: "s1", project_id: "p1" },
      { id: "s2", project_id: "p1" },
    ])
    expect(mod.getSnapshot().selectedSessionId).toBeNull()

    // A clone's token ends on its own operation's outcome, not on somebody
    // else's error.
    mod.openCloneProject()
    mod.setCloneProjectUrl("https://example.com/owner/repo.git")
    mod.setCloneProjectPath("/home/u/repo")
    mod.submitCloneProject()
    await vi.waitFor(() => expect(mod.getSnapshot().cloneProject).toBeNull())
    mod.eventsSocket.onEvent({
      event: "status",
      key: "op-other",
      tone: "error",
      message: "Something else failed",
    })
    expect(mod.getSnapshot().pendingCreateFocus).not.toBeNull()
  })

  it("expires a stale pending focus instead of grabbing a later session", async () => {
    // A create that never lands must not leave the token armed forever: once it
    // ages past the TTL, a later unrelated session in the same project is ignored
    // and the token disarms itself.
    const realNow = Date.now
    const spy = vi.spyOn(Date, "now").mockImplementation(() => realNow.call(Date))
    try {
      const mod = await loadStore()
      await pushSpine(mod, [{ id: "s1", project_id: "p1" }])
      mod.openCreateAgent("p1")
      mod.submitNameDialog("my-agent")
      expect(mod.getSnapshot().pendingCreateFocus).not.toBeNull()
      // Jump the clock past the focus TTL (90s) before the agent ever arrives.
      spy.mockImplementation(() => realNow.call(Date) + 91_000)
      await pushSpine(mod, [
        { id: "s1", project_id: "p1" },
        { id: "s2", project_id: "p1" },
      ])
      expect(mod.getSnapshot().selectedSessionId).toBeNull()
      expect(mod.getSnapshot().pendingCreateFocus).toBeNull()
    } finally {
      spy.mockRestore()
    }
  })

  it("does not arm focus when a fork's source session is unknown", async () => {
    const mod = await loadStore()
    await pushSpine(mod, [{ id: "s1", project_id: "p1" }])
    // Fork a session that isn't in the spine: the project can't be resolved,
    // so no token is armed (rather than an unscoped, any-project one).
    mod.openForkAgent("ghost")
    mod.submitNameDialog("fork-name")
    expect(mod.getSnapshot().pendingCreateFocus).toBeNull()
    // With no token armed, a new session must not be auto-focused.
    await pushSpine(mod, [
      { id: "s1", project_id: "p1" },
      { id: "x", project_id: "p1" },
    ])
    expect(mod.getSnapshot().selectedSessionId).toBeNull()
  })

  it("focuses a standalone agent this client created", async () => {
    const mod = await loadStore()
    await pushSpine(mod, [{ id: "s1", project_id: "p1" }])
    mod.createStandaloneAgent("/home/dev/scratch", "scratch", "claude")
    await pushSpine(mod, [
      { id: "s1", project_id: "p1" },
      { id: "sa1", folder: "/home/dev/scratch" },
    ])
    expect(mod.getSnapshot().selectedSessionId).toBe("sa1")
    expect(fakeLocation.hash).toBe("#/agent/sa1")
    // The token is consumed so a later spine can't re-fire focus.
    expect(mod.getSnapshot().pendingCreateFocus).toBeNull()
  })

  it("does not let a standalone create grab a new agent in a project", async () => {
    const mod = await loadStore()
    await pushSpine(mod, [{ id: "s1", project_id: "p1" }])
    mod.createStandaloneAgent("/home/dev/scratch", "scratch", "claude")
    // Another client's project agent lands first: it is not the one we created.
    await pushSpine(mod, [
      { id: "s1", project_id: "p1" },
      { id: "theirs", project_id: "p1" },
    ])
    expect(mod.getSnapshot().selectedSessionId).toBeNull()
    expect(mod.getSnapshot().pendingCreateFocus).not.toBeNull()
    // Ours arrives with a folder of its own and wins the focus.
    await pushSpine(mod, [
      { id: "s1", project_id: "p1" },
      { id: "theirs", project_id: "p1" },
      { id: "mine", folder: "/home/dev/scratch" },
    ])
    expect(mod.getSnapshot().selectedSessionId).toBe("mine")
  })

  it("does not let a project create grab a new standalone agent", async () => {
    const mod = await loadStore()
    await pushSpine(mod, [{ id: "s1", project_id: "p1" }])
    mod.openCreateAgent("p1")
    mod.submitNameDialog("my-agent")
    // A standalone agent belongs to no project, so it cannot satisfy a
    // project-scoped token however new it is.
    await pushSpine(mod, [
      { id: "s1", project_id: "p1" },
      { id: "loose", folder: "/home/dev/scratch" },
    ])
    expect(mod.getSnapshot().selectedSessionId).toBeNull()
    expect(mod.getSnapshot().pendingCreateFocus).not.toBeNull()
  })

})

describe("auto-focus the agent a clone starts", () => {
  // Arm a clone the way the dialog does: open it, fill it, submit, and wait for
  // the 202 to hand back the operation the token then follows.
  async function startClone(
    mod: Awaited<ReturnType<typeof loadStore>>,
    agentName: string,
  ) {
    mod.openCloneProject()
    mod.setCloneProjectUrl("https://example.com/owner/repo.git")
    mod.setCloneProjectPath("/home/u/repo")
    mod.setCloneProjectName(agentName)
    mod.submitCloneProject()
    await vi.waitFor(() => expect(mod.getSnapshot().cloneProject).toBeNull())
  }

  it("selects the agent the clone's operation names, and no other new agent", async () => {
    const mod = await loadStore()
    await pushSpine(mod, [{ id: "s1", project_id: "p1", title: "fixer" }], ["p1"])
    await startClone(mod, "fixer")
    // Another client's new project with an agent of the same name is not ours.
    await pushSpine(
      mod,
      [
        { id: "s1", project_id: "p1", title: "fixer" },
        { id: "s2", project_id: "p2", title: "fixer" },
      ],
      ["p1", "p2"],
    )
    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(mod.getSnapshot().selectedSessionId).toBeNull()
    expect(mod.getSnapshot().pendingCreateFocus).not.toBeNull()

    setRecord({ state: "running", created: ["p3", "s3"] })
    await pushSpine(
      mod,
      [
        { id: "s1", project_id: "p1", title: "fixer" },
        { id: "s2", project_id: "p2", title: "fixer" },
        { id: "s3", project_id: "p3", title: "fixer" },
      ],
      ["p1", "p2", "p3"],
    )
    await vi.waitFor(() => expect(mod.getSnapshot().selectedSessionId).toBe("s3"))
    expect(mod.getSnapshot().pendingCreateFocus).toBeNull()
  })

  it("stays armed for as long as the clone's operation runs", async () => {
    const mod = await loadStore()
    await startClone(mod, "fixer")
    const realNow = Date.now()
    vi.spyOn(Date, "now").mockReturnValue(realNow + 2 * 60 * 60_000)
    await pushSpine(mod, [{ id: "s1", project_id: "p2", title: "other" }], ["p2"])
    expect(mod.getSnapshot().pendingCreateFocus).not.toBeNull()
    setRecord({ state: "running", created: ["p2", "s2"] })
    await pushSpine(
      mod,
      [
        { id: "s1", project_id: "p2", title: "other" },
        { id: "s2", project_id: "p2", title: "fixer" },
      ],
      ["p2"],
    )
    await vi.waitFor(() => expect(mod.getSnapshot().selectedSessionId).toBe("s2"))
    vi.restoreAllMocks()
  })

  it("gives up when the clone's own operation ends without an agent", async () => {
    const mod = await loadStore()
    await startClone(mod, "fixer")
    setRecord({ state: "failed", created: [] })
    await vi.waitFor(() => expect(mod.getSnapshot().pendingCreateFocus).toBeNull())
  })

  it("keeps waiting through the hand-over and a warning, until the operation's outcome", async () => {
    const mod = await loadStore()
    await startClone(mod, "fixer")
    // Dismissing the hand-over's toast animates it out, which a bare node
    // environment has no frame loop for.
    vi.stubGlobal("requestAnimationFrame", () => 0)
    mod.eventsSocket.onEvent({ event: "status", key: "op-clone", tone: "busy", message: "Cloning" })
    mod.eventsSocket.onEvent({ event: "status_cleared", key: "op-clone" })
    // The status line gives up on a spinner past its ceiling while the work
    // still runs; that warning is not the operation's outcome.
    mod.eventsSocket.onEvent({
      event: "status",
      key: "op-clone",
      tone: "warning",
      message: "This operation has reported nothing for 30 minutes.",
    })
    expect(mod.getSnapshot().pendingCreateFocus).not.toBeNull()

    const realNow = Date.now()
    vi.spyOn(Date, "now").mockReturnValue(realNow + 91_000)
    await pushSpine(mod, [{ id: "s1", project_id: "p2", title: "fixer" }], ["p2"])
    expect(mod.getSnapshot().selectedSessionId).toBeNull()
    expect(mod.getSnapshot().pendingCreateFocus).not.toBeNull()
    setRecord({ state: "succeeded", created: ["p2", "s1"] })
    await vi.waitFor(() => expect(mod.getSnapshot().selectedSessionId).toBe("s1"))
    vi.restoreAllMocks()
  })

  it("selects the agent at once when the clone finished before its 202 was read", async () => {
    const mod = await loadStore()
    let accept: () => void = () => {}
    cloneAccepted = new Promise<void>((resolve) => {
      accept = resolve
    })
    mod.openCloneProject()
    mod.setCloneProjectUrl("https://example.com/owner/repo.git")
    mod.setCloneProjectPath("/home/u/repo")
    mod.setCloneProjectName("fixer")
    mod.submitCloneProject()
    // The whole clone, its final and its agent all arrive ahead of the reply.
    setRecord({ state: "succeeded", created: ["p2", "s2"] })
    mod.eventsSocket.onEvent({ event: "status", key: "op-clone", tone: "info", message: "Done" })
    await pushSpine(mod, [{ id: "s2", project_id: "p2", title: "fixer" }], ["p2"])
    expect(mod.getSnapshot().selectedSessionId).toBeNull()

    accept()
    await vi.waitFor(() => expect(mod.getSnapshot().selectedSessionId).toBe("s2"))
    expect(mod.getSnapshot().pendingCreateFocus).toBeNull()
  })
})
