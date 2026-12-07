// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react"
import type * as React from "react"

import { FakeWebSocket } from "@/test/fakeWebSocket"
import { installBootStubsAndMatchMedia } from "@/test/bootStubs"
import type { ChangedFileView } from "@/lib/types"

vi.mock("@/components/SimpleTooltip", () => ({
  SimpleTooltip: ({ children }: { children: React.ReactElement }) => children,
}))

installBootStubsAndMatchMedia()
if (!Element.prototype.getAnimations) {
  Element.prototype.getAnimations = () => []
}

class StubResizeObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
}

function makeFile(path: string, additions = 5): ChangedFileView {
  return {
    path,
    status: "?",
    additions,
    deletions: 0,
    binary: false,
    diff_excluded: false,
  }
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

function jsonResponse(body: unknown, status = 200) {
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => body,
    text: async () => JSON.stringify(body),
    headers: { get: () => "application/json" },
  } as unknown as Response
}

interface DeferredResponse {
  promise: Promise<Response>
  resolve: (body: unknown) => void
  aborted: () => boolean
}

function deferResponse(signal?: AbortSignal | null): DeferredResponse {
  let resolveFn: (r: Response) => void = () => {}
  let rejectFn: (e: unknown) => void = () => {}
  let wasAborted = false
  const promise = new Promise<Response>((resolve, reject) => {
    resolveFn = resolve
    rejectFn = reject
  })
  if (signal) {
    const onAbort = () => {
      wasAborted = true
      rejectFn(new DOMException("The operation was aborted.", "AbortError"))
    }
    if (signal.aborted) onAbort()
    else signal.addEventListener("abort", onAbort, { once: true })
  }
  return {
    promise,
    resolve: (body: unknown) => resolveFn(jsonResponse(body)),
    aborted: () => wasAborted,
  }
}

let visibilityState: "visible" | "hidden" = "visible"
let nextChangesReplies: ((signal?: AbortSignal | null) => Promise<Response>)[] = []
let changesFetches = 0
let workspaceSessions = [makePlainSession("made")]
let addedDocListeners: [string, EventListenerOrEventListenerObject, AddEventListenerOptions | boolean | undefined][] = []
let addedWinListeners: [string, EventListenerOrEventListenerObject, AddEventListenerOptions | boolean | undefined][] = []
const origDocAdd = document.addEventListener.bind(document)
const origWinAdd = window.addEventListener.bind(window)

function setTabVisibility(next: "visible" | "hidden"): void {
  visibilityState = next
  act(() => {
    document.dispatchEvent(new Event("visibilitychange"))
  })
}

const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
  const u = String(url)
  if (u.includes("/api/v1/auth/status")) {
    return jsonResponse({ password_set: false, required_here: false, signed_in: false })
  }
  if (u.includes("/api/v1/bootstrap")) {
    return jsonResponse({
      show_changes_pane: true,
      available_providers: ["claude"],
      default_provider: "claude",
      macros: [],
      projects: [],
    })
  }
  if (u.includes("/api/v1/workspace")) {
    return jsonResponse({
      projects: [],
      terminals: [],
      sessions: workspaceSessions,
      sidebar: { groups: [], agentless_start: null },
    })
  }
  if (u.includes("/changes") && (!init?.method || init.method === "GET")) {
    changesFetches += 1
    const handler = nextChangesReplies.shift()
    if (handler) return handler(init?.signal)
    return jsonResponse({ rev: changesFetches, staged: [], unstaged: [] })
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
  visibilityState = "visible"
  nextChangesReplies = []
  changesFetches = 0
  workspaceSessions = [makePlainSession("made")]
  addedDocListeners = []
  addedWinListeners = []
  vi.spyOn(document, "addEventListener").mockImplementation((type, listener, opts) => {
    addedDocListeners.push([type, listener, opts])
    origDocAdd(type, listener, opts)
  })
  vi.spyOn(window, "addEventListener").mockImplementation((type, listener, opts) => {
    addedWinListeners.push([type, listener, opts])
    origWinAdd(type, listener, opts)
  })
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: () => visibilityState,
  })
  vi.stubGlobal("ResizeObserver", StubResizeObserver)
  vi.stubGlobal("WebSocket", FakeWebSocket)
  vi.stubGlobal("fetch", fetchMock)
  vi.resetModules()
})

afterEach(async () => {
  cleanup()
  const store = await import("@/lib/store")
  store.eventsSocket.dispose()
  const exp = await import("@/lib/changesExpansion")
  exp.resetExpansionsForTests()
  for (const [type, listener, opts] of addedDocListeners) {
    document.removeEventListener(type, listener, opts)
  }
  for (const [type, listener, opts] of addedWinListeners) {
    window.removeEventListener(type, listener, opts)
  }
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
  installBootStubsAndMatchMedia()
})

async function bootApp() {
  const store = await import("@/lib/store")
  const { ChangedFiles } = await import("./ChangedFiles")
  const { ConfirmDiscardFileDialog } = await import("./ConfirmDiscardFileDialog")
  await waitFor(() => {
    expect(store.getSnapshot().booted).toBe(true)
    expect(store.getSnapshot().bootstrap).not.toBeNull()
    expect(store.getSnapshot().spine).not.toBeNull()
  })
  return { store, ChangedFiles, ConfirmDiscardFileDialog }
}

describe("plain-folder Changes pane hidden-tab behaviour as a person sees it", () => {
  it("hiding and showing the tab never flashes Loading files…, keeps the old list until the fresh one arrives, and keeps an open Discard confirmation open throughout", async () => {
    nextChangesReplies.push(async () =>
      jsonResponse({
        rev: 1,
        staged: [],
        unstaged: [makeFile("notes.md", 5), makeFile("old.txt", 2)],
      }),
    )
    const { store, ChangedFiles, ConfirmDiscardFileDialog } = await bootApp()
    const seenPhases: string[] = []
    let watching = false
    function PhaseWatcher() {
      const { changes } = store.useDux()
      if (watching) seenPhases.push(changes.phase)
      return null
    }
    const { container } = render(
      <>
        <PhaseWatcher />
        <ChangedFiles />
        <ConfirmDiscardFileDialog />
      </>,
    )

    act(() => store.selectSession("made"))
    await waitFor(() => {
      expect(screen.getByText("notes.md")).toBeTruthy()
      expect(screen.getByText("old.txt")).toBeTruthy()
    })

    // Open the Discard confirmation for notes.md the way a person does from its row menu.
    fireEvent.click(screen.getByLabelText("Actions for notes.md"))
    const rowMenu = within(await screen.findByRole("menu"))
    fireEvent.click(rowMenu.getByText("Discard…"))
    const openDialog = await screen.findByRole("dialog")
    expect(openDialog.textContent).toContain("Discard notes.md?")

    // Watch every DOM mutation and store render from here on: "Loading files…" must never appear.
    watching = true
    let sawLoadingText = false
    const observer = new MutationObserver(() => {
      if ((container.textContent ?? "").includes("Loading files…")) {
        sawLoadingText = true
      }
    })
    observer.observe(container, { childList: true, subtree: true, characterData: true })

    // Queue a held response for the fresh read that runs when the tab becomes visible again.
    let freshFetch: DeferredResponse | null = null
    nextChangesReplies.push((signal) => {
      freshFetch = deferResponse(signal)
      return freshFetch.promise
    })

    const pane = within(container)

    // Tab hides: old list and Discard dialog stay on screen, no new read starts.
    setTabVisibility("hidden")
    expect(pane.queryByText("Loading files…")).toBeNull()
    expect(pane.getByText("notes.md")).toBeTruthy()
    expect(pane.getByText("old.txt")).toBeTruthy()
    expect(screen.getByRole("dialog").textContent).toContain("Discard notes.md?")
    expect(changesFetches).toBe(1)

    // Tab becomes visible again: fresh fetch starts, but BEFORE it resolves the old list
    // stays on screen, there is no "Loading files…", and the Discard confirmation stays open.
    setTabVisibility("visible")
    await waitFor(() => expect(changesFetches).toBe(2))
    expect(freshFetch).not.toBeNull()
    expect(pane.queryByText("Loading files…")).toBeNull()
    expect(pane.getByText("notes.md")).toBeTruthy()
    expect(pane.getByText("old.txt")).toBeTruthy()
    expect(pane.queryByText("fresh.txt")).toBeNull()
    expect(screen.getByRole("dialog").textContent).toContain("Discard notes.md?")

    // Fresh response arrives: screen updates to the fresh list and the Discard confirmation stays open.
    await act(async () => {
      freshFetch!.resolve({
        rev: 2,
        staged: [],
        unstaged: [makeFile("fresh.txt", 9), makeFile("notes.md", 5)],
      })
    })
    await waitFor(() => {
      expect(pane.getByText("fresh.txt")).toBeTruthy()
      expect(pane.queryByText("old.txt")).toBeNull()
    })
    expect(pane.getByText("notes.md")).toBeTruthy()
    expect(screen.getByRole("dialog").textContent).toContain("Discard notes.md?")
    expect(pane.queryByText("Loading files…")).toBeNull()

    observer.disconnect()
    expect(seenPhases).not.toContain("loading")
    expect(seenPhases).not.toContain("idle")
    expect(sawLoadingText).toBe(false)
  })

  it("a listing that was under way when the tab was hidden ends in a list when the tab returns", async () => {
    let firstFetch: DeferredResponse | null = null
    let secondFetch: DeferredResponse | null = null
    nextChangesReplies.push(
      (signal) => {
        firstFetch = deferResponse(signal)
        return firstFetch.promise
      },
      (signal) => {
        secondFetch = deferResponse(signal)
        return secondFetch.promise
      },
    )
    const { store, ChangedFiles } = await bootApp()
    render(<ChangedFiles />)

    act(() => store.selectSession("made"))
    await waitFor(() => {
      expect(changesFetches).toBe(1)
      expect(screen.getByText("Loading files…")).toBeTruthy()
    })

    // Hide the tab while the initial listing is still in flight; the in-flight request is aborted.
    setTabVisibility("hidden")
    expect(firstFetch!.aborted()).toBe(true)

    // Return to the tab: a fresh listing starts and ends with the files on screen.
    setTabVisibility("visible")
    await waitFor(() => expect(changesFetches).toBe(2))
    await act(async () => {
      secondFetch!.resolve({
        rev: 1,
        staged: [],
        unstaged: [makeFile("arrived.md", 3)],
      })
    })
    await waitFor(() => {
      expect(screen.getByText("arrived.md")).toBeTruthy()
      expect(screen.queryByText("Loading files…")).toBeNull()
    })
  })

  it("clears the old list when nothing is selected any more or the Changes pane is hidden while the tab is hidden", async () => {
    nextChangesReplies.push(
      async () =>
        jsonResponse({
          rev: 1,
          staged: [],
          unstaged: [makeFile("notes.md", 5)],
        }),
      async () =>
        jsonResponse({
          rev: 2,
          staged: [],
          unstaged: [makeFile("notes.md", 5)],
        }),
    )
    const { store, ChangedFiles } = await bootApp()
    render(<ChangedFiles />)

    act(() => store.selectSession("made"))
    await waitFor(() => expect(screen.getByText("notes.md")).toBeTruthy())

    // Hide the tab, then clear selection via the agent disappearing from the workspace while hidden.
    setTabVisibility("hidden")
    expect(screen.getByText("notes.md")).toBeTruthy()

    workspaceSessions = []
    act(() => {
      store.eventsSocket.onEvent({
        event: "workspace",
        workspace: {
          rev: 2,
          projects: [],
          terminals: [],
          sessions: [],
          sidebar: { groups: [], agentless_start: null },
        },
      } as never)
    })
    await waitFor(() => {
      expect(store.getSnapshot().selectedSessionId).toBeNull()
      expect(store.getSnapshot().changes.phase).toBe("idle")
      expect(store.getSnapshot().changes.unstaged).toEqual([])
      expect(screen.queryByText("notes.md")).toBeNull()
    })

    // Restore the session, show it, hide the tab, then hide the Changes pane while hidden:
    // no old list may linger in the store.
    workspaceSessions = [makePlainSession("made")]
    setTabVisibility("visible")
    act(() => {
      store.eventsSocket.onEvent({
        event: "workspace",
        workspace: {
          rev: 3,
          projects: [],
          terminals: [],
          sessions: workspaceSessions,
          sidebar: { groups: [], agentless_start: null },
        },
      } as never)
      store.selectSession("made")
    })
    await waitFor(() => expect(screen.getByText("notes.md")).toBeTruthy())

    setTabVisibility("hidden")
    act(() => store.toggleChangesPane())
    expect(store.getSnapshot().changes.phase).toBe("idle")
    expect(store.getSnapshot().changes.unstaged).toEqual([])
  })
})
