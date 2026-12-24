// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react"

import type { DragEndEvent } from "@dnd-kit/core"
import {
  fireAnimationIteration,
  fireAnimationStart,
  expectLookEasesIn,
  stubGlyphEase,
} from "@/test/animationEvents"
import type { DuxState } from "@/lib/store"
import { HOVER_REVEAL, REVEAL_ROW, REVEALED_ON_ANY_FOCUS } from "@/lib/hoverReveal"
import type { SessionView, TerminalView } from "@/lib/types"

// Drag-from-any-mode contract. dnd-kit cannot run a real drag under jsdom (it
// measures rects), so DndContext is mocked to a passthrough that CAPTURES each
// `onDragEnd` and the tests call
// it with synthetic DragEndEvents. useSortable is a static stub; what these
// tests pin about drag AVAILABILITY is therefore the component's own
// `sortable ? dragProps : {}` gate (main rows carry the sortable attributes in
// every mode, quiet-tail rows never do), not dnd-kit's internals.
const dragEndHandlers: ((event: DragEndEvent) => void)[] = []
vi.mock("@dnd-kit/core", () => ({
  DndContext: ({
    children,
    onDragEnd,
  }: {
    children: React.ReactNode
    onDragEnd: (event: DragEndEvent) => void
  }) => {
    dragEndHandlers.push(onDragEnd)
    return children
  },
  MouseSensor: class {},
  TouchSensor: class {},
  closestCenter: () => {},
  useSensor: () => ({}),
  useSensors: (...sensors: unknown[]) => sensors,
}))
vi.mock("@dnd-kit/sortable", () => ({
  SortableContext: ({ children }: { children: React.ReactNode }) => children,
  verticalListSortingStrategy: {},
  useSortable: (sortable: { id: string }) => ({
    attributes: { role: "button", "aria-roledescription": "sortable" },
    listeners: {},
    setNodeRef: () => {},
    transform: null,
    transition: undefined,
    isDragging: mockDraggingRows.includes(sortable.id),
  }),
}))

// The row ids the sortable stub reports as being dragged right now.
let mockDraggingRows: string[] = []

const reorderAgentsMock = vi.fn()
const reorderTerminalsMock = vi.fn()
const placeTerminalsInListMock = vi.fn()
const setAgentSortMock = vi.fn()
const openNewAgentPickerMock = vi.fn()
const openAddProjectMock = vi.fn()
const createStandaloneTerminalMock = vi.fn()
const openEditorMock = vi.fn()
const terminalRowLandingMock = vi.fn((id: string) => id)
const openDeleteTerminalMock = vi.fn()
const openDeleteTerminalRowMock = vi.fn()
const openForceStopClosingMock = vi.fn()
const notifyInfoMock = vi.fn()
vi.mock("@/lib/notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/notify")>()
  return { ...actual, notifyInfo: (...args: unknown[]) => notifyInfoMock(...args) }
})
let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    reorderAgents: (...args: unknown[]) => reorderAgentsMock(...args),
    reorderTerminals: (...args: unknown[]) => reorderTerminalsMock(...args),
    placeTerminalsInList: (...args: unknown[]) => placeTerminalsInListMock(...args),
    setAgentSort: (...args: unknown[]) => setAgentSortMock(...args),
    openNewAgentPicker: (...args: unknown[]) => openNewAgentPickerMock(...args),
    openAddProject: (...args: unknown[]) => openAddProjectMock(...args),
    createStandaloneTerminal: (...args: unknown[]) =>
      createStandaloneTerminalMock(...args),
    openEditor: (...args: unknown[]) => openEditorMock(...args),
    terminalRowLanding: (id: string) => terminalRowLandingMock(id),
    openDeleteTerminal: (...args: unknown[]) => openDeleteTerminalMock(...args),
    openDeleteTerminalRow: (...args: unknown[]) => openDeleteTerminalRowMock(...args),
    openForceStopClosing: (...args: unknown[]) => openForceStopClosingMock(...args),
  }
})

// The store touches localStorage at import time (pulled in transitively), so
// stub the browser globals BEFORE the module graph evaluates.
function installStubs() {
  const mem = new Map<string, string>()
  vi.stubGlobal("localStorage", {
    getItem: (k: string) => mem.get(k) ?? null,
    setItem: (k: string, v: string) => void mem.set(k, String(v)),
    removeItem: (k: string) => void mem.delete(k),
    clear: () => mem.clear(),
  })
  vi.stubGlobal(
    "fetch",
    vi.fn(() => Promise.reject(new Error("offline test"))),
  )
  // AgentActionsMenu (rendered by these rows) calls useIsMobile(), whose
  // subscription needs matchMedia; jsdom has none. Same inert stub
  // TerminalPane.test.tsx installs; matches:false = desktop.
  vi.stubGlobal(
    "matchMedia",
    vi.fn((query: string) => ({
      matches: false,
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => false,
    })),
  )
}
installStubs()
const { FlatAgentList } = await import("./FlatAgentList")
const { REORDER_REFUSED_DURING_SEARCH } = await import("@/lib/agentSearch")
const { resetQuietTailManualChoiceForTests } = await import("@/lib/quietTailChoice")

function makeSession(
  over: Omit<Partial<SessionView>, "workspace"> & {
    id: string
    project_id?: string
    branch_name?: string
  },
): SessionView {
  return {
    workspace: {
      kind: "managed",
      project_id: over.project_id ?? "p1",
      branch_name: over.branch_name ?? over.id,
      initial_branch: over.branch_name ?? over.id,
      branch_provenance: "created",
      source_branch: "main",
      worktree_path: `/tmp/${over.id}`,
    },
    title: over.id,
    provider: "claude",
    status: "active",
    auto_reopen_enabled: false,
    tabs: [],
    has_output: false,
    working: false,
    typing: false,
    needs_attention: false,
    slot_tab_id: over.id,
    created_at: "2026-07-17T12:00:00Z",
    updated_at: "2026-07-17T12:00:00Z",
    ...over,
  } as SessionView
}

function makeTerminal(over: Partial<TerminalView> & { id: string }): TerminalView {
  return {
    owner: { kind: "project", project_id: "p1" },
    label: over.id,
    has_output: false,
    working: false,
    typing: false,
    foreground_cmd: null,
    sort_order: 0,
    created_at: "2026-07-17T12:00:00Z",
    updated_at: "2026-07-17T12:00:00Z",
    ...over,
  } as TerminalView
}

// Base (persisted) order deliberately differs from name order, and an exited
// session sits in the MIDDLE of the base so the totalized capture is visible:
// name-displayed = [alpha, mike, zeta] main + [gone] tail.
function makeState(sort: string): DuxState {
  return {
    spine: {
      projects: [{ id: "p1", name: "Repo" }],
      // Two project terminals, rows of the list, in one flat, owner-tagged
      // collection ordered by `sort_order`. With no anchor they lead the
      // manual order.
      terminals: [
        makeTerminal({
          id: "t-z",
          label: "zsh",
          sort_order: 1,
          // A running foreground command so the row DISPLAYS "zsh" (an
          // idle terminal reads a plain "Terminal"); the highlight test
          // needs the displayed string to be the matched one.
          foreground_cmd: "zsh",
        }),
        makeTerminal({ id: "t-a", label: "bash", sort_order: 2 }),
      ],
      sessions: [
        makeSession({ id: "zeta", title: "Zeta" }),
        makeSession({ id: "gone", title: "Gone", status: "exited" }),
        // A branch that diverges from the title so line two renders it (the
        // branch-hit highlight test needs a visible branch).
        makeSession({ id: "alpha", title: "Alpha", branch_name: "feat/silver" }),
        makeSession({ id: "mike", title: "Mike" }),
      ],
      // A real sidebar group: `partitionProjects` resolves project display
      // names from here, and the project-hit highlight/filter tests need
      // `projectName("p1")` to be "Repo", not a fallback.
      sidebar: {
        groups: [{ project_id: "p1", name: "Repo", orphaned: false }],
        agentless_start: null,
      },
    },
    bootstrap: null,
    selectedTarget: null,
    agentSearch: "",
    agentSort: sort,
    pendingAgentOrder: null,
    pendingTerminalOrder: null,
    pendingTerminalPlacement: {},
    changes: null,
    createTabInFlight: [],
  } as unknown as DuxState
}

const handlers = {
  onSelectSession: vi.fn(),
  onSelectTerminal: vi.fn(),
}

beforeEach(() => {
  dragEndHandlers.length = 0
  mockDraggingRows = []
  reorderAgentsMock.mockClear()
  reorderTerminalsMock.mockClear()
  placeTerminalsInListMock.mockClear()
  setAgentSortMock.mockClear()
  notifyInfoMock.mockClear()
  openNewAgentPickerMock.mockClear()
  openAddProjectMock.mockClear()
  createStandaloneTerminalMock.mockClear()
  mockState = makeState("name")
  resetQuietTailManualChoiceForTests()
  installStubs()
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

function listDragEnd(): (event: DragEndEvent) => void {
  const h = dragEndHandlers[0]
  if (!h) throw new Error("the list's DndContext is not mounted")
  return h
}

function drop(handler: (event: DragEndEvent) => void, active: string, over: string) {
  handler({ active: { id: active }, over: { id: over } } as DragEndEvent)
}

describe("FlatAgentList terminal rows", () => {
  function withRow(): DuxState {
    const state = makeState("manual")
    const owner = { kind: "standalone", cwd_label: "~/play" } as const
    state.spine!.terminals = [
      makeTerminal({ id: "a", label: "Terminal 1", owner, row: { id: "trow-1", tab_index: 0, tab_count: 3 } }),
      makeTerminal({ id: "b", label: "Terminal 2", owner, row: { id: "trow-1", tab_index: 1, tab_count: 3 }, working: true }),
      makeTerminal({ id: "c", label: "Terminal 3", owner, row: { id: "trow-1", tab_index: 2, tab_count: 3 } }),
    ]
    return state
  }

  it("shows a row of several tabs once, with its tab count, running while any tab runs", () => {
    mockState = withRow()
    const { container } = render(<FlatAgentList handlers={handlers} />)
    const rows = [...container.querySelectorAll('[data-sidebar-row^="terminal"]')]
    expect(rows.map((row) => row.getAttribute("data-sidebar-row"))).toEqual(["terminal-row:trow-1"])
    expect(rows[0].textContent).toContain("Terminal")
    expect(rows[0].textContent).toContain("Running")
    expect(rows[0].textContent).toContain("3 tabs")
  })

  it("opens the row on the tab it lands on, and is selected while any of its tabs is", () => {
    terminalRowLandingMock.mockImplementationOnce(() => "c")
    mockState = { ...withRow(), selectedTarget: { kind: "terminal", terminalId: "b", owner: { kind: "standalone" } } } as DuxState
    const { container } = render(<FlatAgentList handlers={handlers} />)
    const row = container.querySelector('[data-sidebar-row="terminal-row:trow-1"]')!
    expect(
      row.querySelector('[data-slot="flat-row-shell"]')!.classList.contains("bg-sidebar-accent"),
    ).toBe(true)
    fireEvent.click(row.querySelector("button")!)
    expect(handlers.onSelectTerminal).toHaveBeenCalledWith("c", { kind: "standalone" })
  })

  it("draws an agent row and a terminal row through the same shared row shell", () => {
    mockState = makeState("name")
    const { container } = render(<FlatAgentList handlers={handlers} />)
    const shell = (row: string) =>
      container.querySelector(`[data-sidebar-row="${row}"] [data-slot="flat-row-shell"]`)
    const agent = shell("agent:alpha")
    const terminal = shell("terminal:t-a")
    expect(agent).toBeTruthy()
    expect(terminal).toBeTruthy()
    expect(agent!.className).toBe(terminal!.className)
  })

  it("lifts a dragged row, for either row kind, from the element that carries the transform", () => {
    mockState = makeState("name")
    mockDraggingRows = ["agent:alpha", "terminal:t-a"]
    const { container } = render(<FlatAgentList handlers={handlers} />)
    for (const key of mockDraggingRows) {
      const outer = container.querySelector(`[data-sidebar-row="${key}"]`)!
      const shell = outer.querySelector('[data-slot="flat-row-shell"]')!
      expect([...outer.classList], `${key}: the row rises`).toContain("z-10")
      expect([...outer.classList], `${key}: its shadow rises with it`).toContain("shadow-lg")
      expect(
        [...shell.classList],
        `${key}: a z-index inside the transform's own stacking context cannot rise`,
      ).not.toContain("z-10")
    }
  })

  it("closes every tab of the row from the row's Close…, and a lone terminal as before", async () => {
    mockState = withRow()
    const { unmount } = render(<FlatAgentList handlers={handlers} />)
    fireEvent.click(screen.getByLabelText("Terminal actions"))
    fireEvent.click(await screen.findByText("Close…"))
    expect(openDeleteTerminalRowMock).toHaveBeenCalledWith("trow-1")
    expect(openDeleteTerminalMock).not.toHaveBeenCalled()
    unmount()

    const lone = withRow()
    lone.spine!.terminals = [
      { ...lone.spine!.terminals[0], row: { id: "trow-1", tab_index: 0, tab_count: 1 } },
    ]
    mockState = lone
    render(<FlatAgentList handlers={handlers} />)
    fireEvent.click(screen.getByLabelText("Terminal actions"))
    fireEvent.click(await screen.findByText("Close…"))
    expect(openDeleteTerminalMock).toHaveBeenCalledWith("a")
  })

  it("finds the row by what runs in any of its tabs, not only the first", () => {
    const state = withRow()
    state.spine!.terminals[2] = { ...state.spine!.terminals[2], foreground_cmd: "htop" }
    ;(state as unknown as { agentSearch: string }).agentSearch = "htop"
    mockState = state
    const { container } = render(<FlatAgentList handlers={handlers} />)
    const rows = [...container.querySelectorAll('[data-sidebar-row^="terminal"]')]
    expect(rows.map((row) => row.getAttribute("data-sidebar-row"))).toEqual(["terminal-row:trow-1"])
  })

  it("moves the whole row when it is dropped elsewhere in the list", () => {
    mockState = withRow()
    render(<FlatAgentList handlers={handlers} />)
    drop(listDragEnd(), "terminal-row:trow-1", "agent:mike")
    expect(placeTerminalsInListMock).toHaveBeenCalledWith({ a: "mike" })
  })
})

describe("FlatAgentList with a terminal row closing", () => {
  const owner = { kind: "standalone", cwd_label: "~/play" } as const
  const closingTab = (id: string, rowId: string, sortOrder: number, before = 0) => ({
    id,
    owner,
    label: `Terminal ${id}`,
    sort_order: sortOrder,
    created_at: "2026-07-17T12:00:00Z",
    updated_at: "2026-07-17T12:00:00Z",
    foreground_cmd: null,
    list_after: "alpha",
    row: { id: rowId, open_tabs_before: before },
  })
  // `trow-2` has both its tabs closing, and the server names it after `y`, the
  // tab it was named after when they closed; `trow-1` has one of its two closing.
  function withClosing(): DuxState {
    const state = makeState("manual")
    state.spine!.terminals = [
      makeTerminal({ id: "a", label: "Terminal a", owner, list_after: "alpha", sort_order: 1, row: { id: "trow-1", tab_index: 0, tab_count: 1 } }),
    ]
    const listRow = {
      name: "Terminal y",
      created_at: "2026-07-17T11:00:00Z",
      updated_at: "2026-07-17T13:00:00Z",
    }
    const x = closingTab("x", "trow-2", 3)
    const y = closingTab("y", "trow-2", 4)
    state.spine!.closing_terminals = [
      closingTab("b", "trow-1", 2, 1),
      { ...x, row: { ...x.row, list_row: listRow } },
      { ...y, row: { ...y.row, list_row: listRow } },
    ]
    return state
  }
  const closingRow = (container: HTMLElement) =>
    container.querySelector('[data-sidebar-row="terminal-row:trow-2"]')!

  it("draws a row whose every tab is closing in its place, reading Closing in the detached colour", () => {
    mockState = withClosing()
    const { container } = render(<FlatAgentList handlers={handlers} />)
    const rows = [...container.querySelectorAll("[data-sidebar-row]")].map((r) =>
      r.getAttribute("data-sidebar-row"),
    )
    expect(rows.slice(rows.indexOf("agent:alpha"), rows.indexOf("agent:alpha") + 3)).toEqual([
      "agent:alpha",
      "terminal-row:trow-1",
      "terminal-row:trow-2",
    ])
    const row = closingRow(container)
    expect(row.textContent).toContain("Terminal y")
    expect(row.textContent).not.toContain("Terminal x")
    expect(row.textContent).toContain("2 tabs")
    expect(screen.getAllByText("Closing")[0].className).toContain("text-dux-detached")
    expect(row.querySelector('[data-slot="closing-glyph"]')?.textContent).toBe("◌")
  })

  it("counts a row's closing tab among its tabs while the row still has an open one", () => {
    mockState = withClosing()
    const { container } = render(<FlatAgentList handlers={handlers} />)
    const row = container.querySelector('[data-sidebar-row="terminal-row:trow-1"]')!
    expect(row.textContent).toContain("2 tabs")
    expect(row.textContent).not.toContain("Closing")
  })

  it("is never dragged; picking it shows its card", () => {
    mockState = withClosing()
    const { container } = render(<FlatAgentList handlers={handlers} />)
    const row = closingRow(container)
    expect(row.querySelector('[aria-roledescription="sortable"]')).toBeNull()
    fireEvent.click(row.querySelector("button")!)
    expect(handlers.onSelectTerminal).toHaveBeenCalledWith("x", { kind: "standalone" })
    drop(listDragEnd(), "terminal-row:trow-1", "terminal-row:trow-2")
    expect(placeTerminalsInListMock).not.toHaveBeenCalled()
    expect(reorderTerminalsMock).not.toHaveBeenCalled()
  })

  it("offers Force stop… alone in its menu, for every closing tab of the row", async () => {
    mockState = withClosing()
    const { container } = render(<FlatAgentList handlers={handlers} />)
    fireEvent.click(closingRow(container).querySelector('[aria-label="Terminal actions"]')!)
    const items = await screen.findAllByRole("menuitem")
    expect(items.map((i) => i.textContent)).toEqual(["Force stop…"])
    fireEvent.click(items[0])
    expect(openForceStopClosingMock).toHaveBeenCalledWith({ kind: "row", rowId: "trow-2" })
  })

  it("is found by its name", () => {
    const state = withClosing()
    ;(state as unknown as { agentSearch: string }).agentSearch = "Terminal y"
    mockState = state
    const { container } = render(<FlatAgentList handlers={handlers} />)
    expect(closingRow(container)).toBeTruthy()
  })

  // The list entry stands for the row's first closing tab, so the second's
  // program is found only through the row's closing tabs.
  it("is found by the program only its second closing tab ran", () => {
    const state = withClosing()
    const closing = state.spine!.closing_terminals!
    closing[2] = { ...closing[2], foreground_cmd: "htop" }
    ;(state as unknown as { agentSearch: string }).agentSearch = "htop"
    mockState = state
    const { container } = render(<FlatAgentList handlers={handlers} />)
    expect(closingRow(container)).toBeTruthy()
  })
})

describe("FlatAgentList one list", () => {
  it("sorts the project and standalone terminals among the agents, above the Inactive tail, with no Terminals divider", () => {
    const state = makeState("name")
    state.spine!.terminals = [
      ...state.spine!.terminals,
      // An agent's own terminal lives with its agent, never in the list.
      makeTerminal({
        id: "t-own",
        label: "aaa-own",
        owner: { kind: "session", session_id: "zeta" },
      }),
    ]
    mockState = state
    const { container } = render(<FlatAgentList handlers={handlers} />)
    const rows = [...container.querySelectorAll("[data-sidebar-row]")].map((row) =>
      row.getAttribute("data-sidebar-row"),
    )
    // By name: alpha, bash (t-a), mike, zeta, zsh (t-z); the tail is collapsed.
    expect(rows).toEqual([
      "agent:alpha",
      "terminal:t-a",
      "agent:mike",
      "agent:zeta",
      "terminal:t-z",
    ])
    expect(screen.queryByText("Terminals")).toBeNull()
    const inactive = screen.getByText("Inactive")
    expect(
      container
        .querySelector('[data-sidebar-row="terminal:t-z"]')!
        .compareDocumentPosition(inactive) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBe(Node.DOCUMENT_POSITION_FOLLOWING)
  })

  it("keeps a stopped agent with a terminal of its own out of the Inactive tail", () => {
    const state = makeState("name")
    state.spine!.terminals = [
      makeTerminal({ id: "t-own", owner: { kind: "session", session_id: "gone" } }),
    ]
    mockState = state
    const { container } = render(<FlatAgentList handlers={handlers} />)
    expect(container.querySelector('[data-sidebar-row="agent:gone"]')).toBeTruthy()
    expect(screen.queryByText("Inactive")).toBeNull()
  })
})

// The Inactive tail is auto-managed until the user toggles it by hand,
// mirroring the TUI's rule: a wholly-dormant workspace (the landing screen
// after a restart, which brings agents back dormant) renders the tail OPEN so
// the agents are not hidden behind a collapsed toggle; any active agent
// collapses it; the first manual toggle takes over from the automation.
describe("FlatAgentList inactive tail auto-open", () => {
  function dormantOnlyState() {
    const state = makeState("name")
    state.spine!.sessions = [
      makeSession({ id: "gone", title: "Gone", status: "exited" }),
      makeSession({ id: "away", title: "Away", status: "detached" }),
    ]
    return state
  }

  it("renders the tail OPEN when no agent is active", () => {
    mockState = dormantOnlyState()
    render(<FlatAgentList handlers={handlers} />)
    expect(
      screen.getByText("Inactive").closest("button")?.getAttribute("aria-expanded"),
    ).toBe("true")
    // The rows themselves are on screen, not just the header.
    expect(screen.getByText("Gone")).toBeTruthy()
    expect(screen.getByText("Away")).toBeTruthy()
  })

  it("a manual collapse wins over the automation and sticks", () => {
    mockState = dormantOnlyState()
    render(<FlatAgentList handlers={handlers} />)
    fireEvent.click(screen.getByText("Inactive"))
    expect(
      screen.getByText("Inactive").closest("button")?.getAttribute("aria-expanded"),
    ).toBe("false")
    expect(screen.queryByText("Gone")).toBeNull()
  })

  it("a manual choice survives an activity flip AND a remount", () => {
    mockState = dormantOnlyState()
    const first = render(<FlatAgentList handlers={handlers} />)
    fireEvent.click(screen.getByText("Inactive"))
    // An agent goes active, then everything goes dormant again: the explicit
    // collapse holds through both flips.
    mockState = makeState("name")
    first.rerender(<FlatAgentList handlers={handlers} />)
    mockState = dormantOnlyState()
    first.rerender(<FlatAgentList handlers={handlers} />)
    expect(
      screen.getByText("Inactive").closest("button")?.getAttribute("aria-expanded"),
    ).toBe("false")
    // Navigation unmounts the sidebar list (mobile hub round trip, the
    // nothing-matches search branch); the page-load-scoped choice survives it.
    first.unmount()
    mockState = dormantOnlyState()
    render(<FlatAgentList handlers={handlers} />)
    expect(
      screen.getByText("Inactive").closest("button")?.getAttribute("aria-expanded"),
    ).toBe("false")
  })

  it("the workspace going dormant while mounted pops an untouched tail open", () => {
    const view = render(<FlatAgentList handlers={handlers} />)
    expect(
      screen.getByText("Inactive").closest("button")?.getAttribute("aria-expanded"),
    ).toBe("false")
    mockState = dormantOnlyState()
    view.rerender(<FlatAgentList handlers={handlers} />)
    expect(
      screen.getByText("Inactive").closest("button")?.getAttribute("aria-expanded"),
    ).toBe("true")
  })

  it("an agent becoming active collapses an untouched tail", () => {
    mockState = dormantOnlyState()
    const view = render(<FlatAgentList handlers={handlers} />)
    expect(
      screen.getByText("Inactive").closest("button")?.getAttribute("aria-expanded"),
    ).toBe("true")
    // The dormant workspace wakes up: one agent goes active. The untouched
    // tail follows the automation and collapses.
    mockState = dormantOnlyState()
    mockState.spine!.sessions = [
      makeSession({ id: "zeta", title: "Zeta" }),
      ...mockState.spine!.sessions,
    ]
    view.rerender(<FlatAgentList handlers={handlers} />)
    expect(
      screen.getByText("Inactive").closest("button")?.getAttribute("aria-expanded"),
    ).toBe("false")
  })
})

// Auto-expanding the Inactive tail on a search hit is DERIVED state: while the
// query matches something quiet the group renders open; clearing the query
// restores the collapsed default; and a manual collapse during a matching query
// wins until the query changes.
describe("FlatAgentList quiet-tail search auto-expand", () => {
  const withQuery = (query: string): DuxState => {
    const state = makeState("name")
    ;(state as unknown as { agentSearch: string }).agentSearch = query
    return state
  }

  it("expands and shows the quiet row when the query hits a quiet agent", () => {
    mockState = withQuery("gone")
    render(<FlatAgentList handlers={handlers} />)
    expect(screen.getByText("Gone")).toBeTruthy()
    expect(
      screen.getByText("Inactive").closest("button")?.getAttribute("aria-expanded"),
    ).toBe("true")
  })

  it("re-collapses when the query is cleared", () => {
    mockState = withQuery("gone")
    const { rerender } = render(<FlatAgentList handlers={handlers} />)
    expect(screen.getByText("Gone")).toBeTruthy()
    mockState = withQuery("")
    rerender(<FlatAgentList handlers={handlers} />)
    expect(screen.queryByText("Gone")).toBeNull()
    expect(
      screen.getByText("Inactive").closest("button")?.getAttribute("aria-expanded"),
    ).toBe("false")
  })

  it("does not reveal quiet rows for a query matching only main agents", () => {
    mockState = withQuery("alpha")
    render(<FlatAgentList handlers={handlers} />)
    expect(screen.queryByText("Gone")).toBeNull()
  })

  it("a manual collapse during a matching query wins until the query changes", () => {
    mockState = withQuery("gone")
    const { rerender } = render(<FlatAgentList handlers={handlers} />)
    expect(screen.getByText("Gone")).toBeTruthy()
    // Explicit collapse while the search holds it open: the user wins.
    fireEvent.click(screen.getByText("Inactive"))
    expect(screen.queryByText("Gone")).toBeNull()
    // Same query keeps the dismissal.
    rerender(<FlatAgentList handlers={handlers} />)
    expect(screen.queryByText("Gone")).toBeNull()
    // The query changes (cleared, then re-typed): the dismissal expires and
    // the matching query auto-expands again.
    mockState = withQuery("")
    rerender(<FlatAgentList handlers={handlers} />)
    mockState = withQuery("gone")
    rerender(<FlatAgentList handlers={handlers} />)
    expect(screen.getByText("Gone")).toBeTruthy()
  })
})

// The list applies the shared search rule's order: an agent whose own repository
// matched comes before one found only through a (hidden) pull request from it.
describe("FlatAgentList search by repository", () => {
  // Alpha has a hidden pull request from acme/infra; Zeta works in acme/infra.
  function searching(query: string): DuxState {
    const state = makeState("name")
    const prFrom = (owner_repo: string, number: number) => ({
      number,
      state: "open" as const,
      title: "",
      url: "",
      overridden: false,
      host: "github.com",
      owner_repo,
    })
    state.spine!.sessions = [
      makeSession({ id: "alpha", title: "Alpha", prs_hidden: [prFrom("acme/infra", 4190)] }),
      makeSession({
        id: "zeta",
        title: "Zeta",
        own_repository: { host: "github.com", owner_repo: "acme/infra" },
      }),
      makeSession({ id: "mike", title: "Mike" }),
    ]
    ;(state as unknown as { agentSearch: string }).agentSearch = query
    return state
  }

  it("refuses a drop while the search shows agents out of their usual order", () => {
    mockState = searching("infra")
    render(<FlatAgentList handlers={handlers} />)
    drop(listDragEnd(), "agent:zeta", "agent:alpha")
    expect(reorderAgentsMock).not.toHaveBeenCalled()
    expect(reorderTerminalsMock).not.toHaveBeenCalled()
    expect(setAgentSortMock).not.toHaveBeenCalled()
    expect(notifyInfoMock).toHaveBeenCalledWith(REORDER_REFUSED_DURING_SEARCH)
  })

  it("takes a drop while the search keeps the usual order", async () => {
    // Alpha and Zeta both match by name, so neither moves.
    mockState = searching("a")
    render(<FlatAgentList handlers={handlers} />)
    drop(listDragEnd(), "agent:zeta", "agent:alpha")
    await vi.waitFor(() => expect(setAgentSortMock).toHaveBeenCalledWith("manual"))
    expect(notifyInfoMock).not.toHaveBeenCalled()
  })

  it("lists the repository's own agent before one found through a hidden pull request", () => {
    mockState = searching("infra")
    render(<FlatAgentList handlers={handlers} />)
    expect(screen.queryByText("Mike")).toBeNull()
    const zetaFirst =
      screen.getByText("Zeta").compareDocumentPosition(screen.getByText("Alpha")) &
      Node.DOCUMENT_POSITION_FOLLOWING
    expect(zetaFirst).toBeTruthy()
  })

  const row = (id: string) => document.querySelector(`[data-sidebar-row="agent:${id}"]`)

  it("says on a line of its own what a row was found through, with the match lit", () => {
    mockState = searching("infra")
    render(<FlatAgentList handlers={handlers} />)
    expect(row("zeta")?.textContent).toContain("Works in acme/infra")
    expect(row("alpha")?.textContent).toContain("Has a pull request from acme/infra")
    const lit = [...(row("alpha")?.querySelectorAll("mark") ?? [])].map((m) => m.textContent)
    expect(lit).toEqual(["infra"])
  })

  it("names a hidden pull request as hidden", () => {
    mockState = searching("#4190")
    render(<FlatAgentList handlers={handlers} />)
    expect(row("alpha")?.textContent).toContain("Pull request #4190, hidden")
  })

  it("names a pull request from another repository by its number, then the repository", () => {
    const state = searching("#4190")
    state.spine!.sessions[0].prs_hidden = [
      { ...state.spine!.sessions[0].prs_hidden![0], own_repo: false },
    ]
    mockState = state
    render(<FlatAgentList handlers={handlers} />)
    expect(row("alpha")?.textContent).toContain("Pull request #4190 from acme/infra, hidden")
    const lit = [...(row("alpha")?.querySelectorAll("mark") ?? [])].map((m) => m.textContent)
    expect(lit).toEqual(["#4190"])
  })

  it("adds no line to a row found by its name", () => {
    mockState = searching("alpha")
    render(<FlatAgentList handlers={handlers} />)
    expect(row("alpha")?.textContent).not.toContain("Pull request")
    expect(row("alpha")?.textContent).not.toContain("Has a pull request")
    expect(row("alpha")?.textContent).not.toContain("Works in")
  })

  const searchLineOf = (id: string) => {
    const line = row(id)?.querySelector('[data-slot="row-search-line"]')
    expect(line).not.toBeNull()
    return line as HTMLElement
  }

  // Stand-in layout for jsdom: reports `boxWidth` on the search line and feeds
  // Canvas measureText from `widthOf`, plus a controllable ResizeObserver so
  // width changes exercise the live re-measure path.
  function stubSearchLineLayout(
    initialWidth: number,
    widthOf: (sample: string) => number = (sample) => Array.from(sample).length * 10,
  ) {
    let boxWidth = initialWidth
    const callbacks: ResizeObserverCallback[] = []
    vi.stubGlobal(
      "ResizeObserver",
      class {
        private readonly cb: ResizeObserverCallback
        constructor(cb: ResizeObserverCallback) {
          this.cb = cb
          callbacks.push(cb)
        }
        observe() {}
        unobserve() {}
        disconnect() {}
      },
    )
    const rectSpy = vi
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockImplementation(function (this: HTMLElement) {
        if (this.getAttribute("data-slot") === "row-search-line") {
          return {
            x: 0,
            y: 0,
            top: 0,
            left: 0,
            bottom: 16,
            right: boxWidth,
            width: boxWidth,
            height: 16,
            toJSON: () => ({}),
          } as DOMRect
        }
        return {
          x: 0,
          y: 0,
          top: 0,
          left: 0,
          bottom: 0,
          right: 0,
          width: 0,
          height: 0,
          toJSON: () => ({}),
        } as DOMRect
      })
    const ctxSpy = vi
      .spyOn(HTMLCanvasElement.prototype, "getContext")
      .mockImplementation(
        () =>
          ({
            font: "",
            letterSpacing: "0px",
            measureText: (sample: string) => ({ width: widthOf(sample) }),
          }) as unknown as CanvasRenderingContext2D,
      )
    return {
      resize(nextWidth: number) {
        boxWidth = nextWidth
        act(() => {
          for (const cb of callbacks) cb([], {} as ResizeObserver)
        })
      },
      restore() {
        rectSpy.mockRestore()
        ctxSpy.mockRestore()
        vi.unstubAllGlobals()
        installStubs()
      },
    }
  }

  it("cuts a late match from the far left so adjacent words and the lit match stay whole", () => {
    // 30 columns at 10px each against the 34-char "Has a pull request from acme/infra".
    const layout = stubSearchLineLayout(300)
    try {
      mockState = searching("infra")
      render(<FlatAgentList handlers={handlers} />)
      const line = searchLineOf("alpha")
      expect(line.textContent).toBe("… pull request from acme/infra")
      expect(line.querySelector("mark")?.textContent).toBe("infra")
    } finally {
      layout.restore()
    }
  })

  it("keeps the start whole and cuts only the tail for an early match, even in a proportional font", () => {
    // Give "P" a wider advance than "…", so a naive width-maximizing cut could be
    // tempted to drop the leading "P" to pack a wider character at the tail.
    const proportional = (sample: string) =>
      Array.from(sample).reduce((sum, ch) => sum + (ch === "P" ? 14 : ch === "…" ? 8 : 10), 0)
    const layout = stubSearchLineLayout(260, proportional)
    try {
      const state = searching("#4190")
      state.spine!.sessions[0].prs_hidden = [
        { ...state.spine!.sessions[0].prs_hidden![0], own_repo: false },
      ]
      mockState = state
      render(<FlatAgentList handlers={handlers} />)
      const line = searchLineOf("alpha")
      expect(line.textContent?.startsWith("Pull request #4190 ")).toBe(true)
      expect(line.textContent?.endsWith("…")).toBe(true)
      expect(line.textContent?.startsWith("…")).toBe(false)
      expect(line.querySelector("mark")?.textContent).toBe("#4190")
    } finally {
      layout.restore()
    }
  })

  it("marks both hidden sides around a match in the middle and leaves a line that fits unchanged", () => {
    const layout = stubSearchLineLayout(200)
    try {
      const state = makeState("name")
      state.spine!.sessions = [
        makeSession({
          id: "mid",
          title: "Mid",
          prs: [
            {
              host: "github.com",
              owner_repo: "acme/platform-infra-service",
              number: 77,
              state: "open",
              draft: false,
              title: "PR",
              url: "https://github.com/acme/platform-infra-service/pull/77",
              own_repo: false,
            },
          ],
        }),
      ]
      ;(state as unknown as { agentSearch: string }).agentSearch = "platform"
      mockState = state
      render(<FlatAgentList handlers={handlers} />)
      const line = searchLineOf("mid")
      expect(line.textContent?.startsWith("…")).toBe(true)
      expect(line.textContent?.endsWith("…")).toBe(true)
      expect(line.querySelector("mark")?.textContent).toBe("platform")

      // Widening the row enough to fit restores the full uncut sentence.
      layout.resize(800)
      expect(line.textContent).toBe("Has a pull request from acme/platform-infra-service")
      expect(line.querySelector("mark")?.textContent).toBe("platform")
    } finally {
      layout.restore()
    }
  })

  it("keeps wide multi-byte characters whole when cutting around a CJK match", () => {
    const cjkWidth = (sample: string) =>
      Array.from(sample).reduce((sum, ch) => sum + (/[\u3000-\u9fff]/.test(ch) ? 20 : 10), 0)
    // "Works in Ägypten/日本語" is 17*10 + 3*20 = 230px; 60px fits "…日本…" (10+20+20+10).
    const layout = stubSearchLineLayout(60, cjkWidth)
    try {
      const state = makeState("name")
      state.spine!.sessions = [
        makeSession({
          id: "unicode",
          title: "Unicode",
          own_repository: { host: "github.com", owner_repo: "Ägypten/日本語" },
        }),
      ]
      ;(state as unknown as { agentSearch: string }).agentSearch = "日本"
      mockState = state
      render(<FlatAgentList handlers={handlers} />)
      const line = searchLineOf("unicode")
      expect(line.textContent).toBe("…日本…")
      expect(line.querySelector("mark")?.textContent).toBe("日本")
    } finally {
      layout.restore()
    }
  })
})

// The agent row never prints the agent's branch, not even when the branch has
// drifted away from the agent's name. The branch's one home is the top bar's
// branch chip (see InsetHeader): a long branch inline made the row noisy on a
// tablet, and the row already says everything it needs to about the agent.
describe("FlatAgentList agent row branch", () => {
  it("does not render the branch on a row whose branch diverges from its name", () => {
    // "Alpha" sits on "feat/silver": the classic drifted row.
    render(<FlatAgentList handlers={handlers} />)
    expect(screen.getByText("Alpha")).toBeTruthy()
    expect(screen.queryByText("feat/silver")).toBeNull()
    expect(document.body.textContent).not.toContain("feat/silver")
  })

  // The row's second line names the FOLDER where an ordinary agent names its
  // project: it is the same fact ("which thing am I in") for the other kind of
  // agent, so it takes the same slot rather than a badge of its own.
  it("names a standalone agent's folder where a managed agent names its project", () => {
    const state = makeState("name")
    state.spine!.sessions = [
      {
        ...state.spine!.sessions[0],
        id: "notes",
        title: "Notes",
        workspace: {
          kind: "folder",
          folder_path: "/home/someone/work/notes",
          folder_label: "~/work/notes",
          repo_status: "no_repo",
          quiet_reason: "This folder has no git repository.",
        },
      } as SessionView,
    ]
    // The project terminals would name the project on their own rows.
    state.spine!.terminals = []
    mockState = state
    render(<FlatAgentList handlers={handlers} />)
    expect(screen.getByText("notes")).toBeTruthy()
    expect(screen.queryByText("~/work/notes")).toBeNull()
    // And no project name, because it belongs to none.
    expect(screen.queryByText("Repo")).toBeNull()
  })

  // The standalone identity glyph is the literal ✷ star, drawn as text the way
  // the terminal rows draw the ↳ arrow, and the glyph plus the folder label
  // wear the dux-standalone identity token (the web twin of the TUI's
  // standalone-location theme color), never a hardcoded color. The star is
  // aria-hidden with an sr-only word beside it, so screen readers speak the
  // MEANING rather than a Unicode name. A managed agent's project tag keeps
  // its plain folder glyph and its muted tone.
  it("marks a standalone agent's folder with the standalone star in the identity tone", () => {
    const state = makeState("name")
    state.spine!.sessions = [
      state.spine!.sessions[0],
      {
        ...state.spine!.sessions[0],
        id: "notes",
        title: "Notes",
        workspace: {
          kind: "folder",
          folder_path: "/home/someone/work/notes",
          folder_label: "~/work/notes",
          repo_status: "no_repo",
          quiet_reason: "This folder has no git repository.",
        },
      } as SessionView,
    ]
    state.spine!.terminals = []
    mockState = state
    render(<FlatAgentList handlers={handlers} />)
    const tag = screen.getByText("notes").closest("span")?.parentElement
    expect(tag).toBeTruthy()
    // The literal star as a text glyph, no icon component behind it.
    const star = tag!.querySelector("[aria-hidden]")
    expect(star?.textContent).toBe("✷")
    expect(tag!.querySelector("svg")).toBeNull()
    // Screen readers get the meaning, not the codepoint.
    expect(tag!.querySelector(".sr-only")?.textContent).toBe("standalone")
    // The identity tone is the dedicated dux-standalone token, scoped to the
    // glyph and the label; the rest of line two stays muted.
    expect(tag!.className).toContain("text-dux-standalone")
    expect(tag!.className).not.toContain("text-muted-foreground")
    // The managed row beside it is untouched: plain folder glyph, no star.
    const project = screen.getByText("Repo").closest("span")?.parentElement
    expect(project!.querySelector("svg.lucide-folder")).toBeTruthy()
    expect(project!.textContent).not.toContain("✷")
    expect(project!.className).toContain("text-muted-foreground")
  })

  // A STANDALONE terminal's owner tag is the same star in the same tone: one
  // indicator, learned once, meaning "this one lives in your folder, not in a
  // dux-managed working copy". A project terminal keeps the ↳ arrow, where it
  // means "owned by".
  it("marks a standalone terminal with the star and keeps the arrow on owned terminals", () => {
    const base = makeState("name")
    mockState = {
      ...base,
      spine: {
        ...base.spine,
        terminals: [
          makeTerminal({
            id: "t-owned",
            label: "owned",
            owner: { kind: "project", project_id: "p2" },
          }),
          makeTerminal({
            id: "t-solo",
            label: "solo",
            owner: { kind: "standalone", cwd_label: "~/play" },
          }),
        ],
      },
    } as DuxState
    render(<FlatAgentList handlers={handlers} />)
    const solo = screen.getByText("play").closest("span")?.parentElement
    expect(solo).toBeTruthy()
    expect(solo!.querySelector("[aria-hidden]")?.textContent).toBe("✷")
    expect(solo!.querySelector(".sr-only")?.textContent).toBe("standalone")
    expect(solo!.className).toContain("text-dux-standalone")
    const owned = screen.getByText("p2").closest("span")?.parentElement
    expect(owned).toBeTruthy()
    expect(owned!.textContent).toContain("↳")
    expect(owned!.textContent).not.toContain("✷")
    expect(owned!.className).not.toContain("text-dux-standalone")
  })

  it("keeps the rest of line two: the project tag, the state word, the tab count", () => {
    const state = makeState("name")
    state.spine!.sessions = state.spine!.sessions.map((s) =>
      s.id === "alpha"
        ? ({ ...s, tabs: [{ id: "alpha" }, { id: "alpha-2" }] } as SessionView)
        : s,
    )
    mockState = state
    render(<FlatAgentList handlers={handlers} />)
    expect(screen.getAllByText("Repo").length).toBeGreaterThan(0)
    expect(screen.getAllByText("Idle").length).toBeGreaterThan(0)
    expect(screen.getByText("2 tabs")).toBeTruthy()
  })
})

// The search-match highlight: the matched part of a row's NAME (the field the
// filter searched and the row displays) wraps in a token-styled emphasis span.
describe("FlatAgentList search-match highlight", () => {
  // What the row SHOWS: the name wrapper's own text, emphasis span included.
  function shown(el: HTMLElement | null | undefined): string {
    if (!el) return ""
    return [...el.childNodes].map((node) => node.textContent ?? "").join("")
  }

  const withQuery = (query: string): DuxState => {
    const state = makeState("name")
    ;(state as unknown as { agentSearch: string }).agentSearch = query
    return state
  }

  it("wraps the matched part of an agent name in the emphasis span", () => {
    mockState = withQuery("alph")
    render(<FlatAgentList handlers={handlers} />)
    const mark = screen.getByText("Alph")
    // The shared match highlight, the one every web search paints with.
    expect(mark.tagName).toBe("MARK")
    // The full label survives around the mark.
    expect(shown(mark.parentElement)).toBe("Alpha")
  })

  it("renders plain labels when no query is active", () => {
    render(<FlatAgentList handlers={handlers} />)
    expect(screen.getByText("Alpha")).toBeTruthy()
    expect(screen.queryByText("Alph")).toBeNull()
  })

  it("highlights a project-name hit on the agent row's second line", () => {
    // "rep" hits the project name "Repo" (and nothing on line one), so the
    // result must explain itself by emphasizing the project text.
    mockState = withQuery("rep")
    render(<FlatAgentList handlers={handlers} />)
    const marks = screen.getAllByText("Rep")
    expect(marks.length).toBeGreaterThan(0)
    for (const mark of marks) {
      expect(mark.tagName).toBe("MARK")
    }
    expect(marks.some((m) => m.parentElement?.textContent === "Repo")).toBe(true)
  })

  it("highlights nothing for a branch-only hit, because the row does not show the branch", () => {
    // The branch stays SEARCHABLE (agentSearch matches on branch_name) but the
    // row never prints it, so a query that hits only the branch filters the row
    // in and highlights nothing. Accepted: the branch's home is the top bar.
    mockState = withQuery("silver")
    render(<FlatAgentList handlers={handlers} />)
    expect(screen.getByText("Alpha")).toBeTruthy()
    expect(screen.queryByText("silver")).toBeNull()
  })

  it("highlights an owner-label hit on the terminal row's second line", () => {
    // "ckend" only occurs in a project terminal's owner label, the project's
    // name, a searched field the row renders on line two.
    mockState = withQuery("ckend")
    mockState.spine!.terminals = [
      makeTerminal({ id: "t-b", owner: { kind: "project", project_id: "Backend" } }),
    ]
    render(<FlatAgentList handlers={handlers} />)
    const mark = screen.getByText("ckend")
    expect(mark.tagName).toBe("MARK")
    expect(mark.parentElement?.textContent).toBe("Backend")
  })

  it("highlights the matched terminal label too", () => {
    // t-z runs "zsh" as its foreground command, so the row displays (and the
    // filter matched) that string.
    mockState = withQuery("zs")
    render(<FlatAgentList handlers={handlers} />)
    const mark = screen.getByText("zs")
    expect(mark.tagName).toBe("MARK")
    expect(shown(mark.parentElement)).toBe("zsh")
  })
})

describe("FlatAgentList drag from any sort mode", () => {
  it("main rows carry drag props in a computed (name) mode; quiet rows never do", () => {
    render(<FlatAgentList handlers={handlers} />)
    // Main rows: the select button is the sortable handle.
    const alphaRow = screen.getByText("Alpha").closest("button")
    expect(alphaRow?.getAttribute("aria-roledescription")).toBe("sortable")
    // The quiet tail (collapsed by default) opens on its toggle; its rows are
    // deliberately NOT sortable in any mode.
    fireEvent.click(screen.getByText("Inactive"))
    const goneRow = screen.getByText("Gone").closest("button")
    expect(goneRow).toBeTruthy()
    expect(goneRow?.getAttribute("aria-roledescription")).toBeNull()
  })

  it("a drop from name mode persists the DISPLAYED order with the move, totally, and flips to manual", async () => {
    render(<FlatAgentList handlers={handlers} />)
    // Displayed (name) = [alpha, t-a, mike, zeta, t-z] with [gone] appended
    // as the tail. Dragging zeta onto alpha's slot within that view keeps the
    // whole screen as the user left it: the agents in that order, and each
    // terminal after the agent it now follows.
    reorderTerminalsMock.mockResolvedValueOnce(true)
    drop(listDragEnd(), "agent:zeta", "agent:alpha")
    expect(reorderTerminalsMock).toHaveBeenCalledWith(["t-a", "t-z"])
    await vi.waitFor(() => expect(setAgentSortMock).toHaveBeenCalledWith("manual"))
    expect(reorderAgentsMock).toHaveBeenCalledWith(["zeta", "alpha", "mike", "gone"])
    expect(placeTerminalsInListMock).toHaveBeenCalledWith({ "t-a": "alpha", "t-z": "mike" })
  })

  // The terminal order is the part the server may refuse, for an agent another
  // device drives; nothing else of the drop is written when it does.
  it("a drop whose terminal order is refused leaves the sort mode and the placements alone", async () => {
    render(<FlatAgentList handlers={handlers} />)
    const refused = Promise.resolve(false)
    reorderTerminalsMock.mockReturnValueOnce(refused)
    drop(listDragEnd(), "agent:zeta", "agent:alpha")
    await refused
    await Promise.resolve()
    expect(setAgentSortMock).not.toHaveBeenCalled()
    expect(reorderAgentsMock).not.toHaveBeenCalled()
    expect(placeTerminalsInListMock).not.toHaveBeenCalled()
  })

  it("a drop in manual mode keeps the base-order move semantics and does not re-flip", () => {
    mockState = makeState("manual")
    render(<FlatAgentList handlers={handlers} />)
    // Base = [t-z, t-a, zeta, gone, alpha, mike]; manual moves within it
    // verbatim, and the terminals at the top stay there.
    drop(listDragEnd(), "agent:zeta", "agent:alpha")
    expect(setAgentSortMock).not.toHaveBeenCalled()
    expect(reorderAgentsMock).toHaveBeenCalledWith(["gone", "alpha", "zeta", "mike"])
    expect(placeTerminalsInListMock).not.toHaveBeenCalled()
    expect(reorderTerminalsMock).not.toHaveBeenCalled()
  })

  it("anchors a dropped terminal after the agent row above it", () => {
    mockState = makeState("manual")
    render(<FlatAgentList handlers={handlers} />)
    drop(listDragEnd(), "terminal:t-a", "agent:mike")
    expect(placeTerminalsInListMock).toHaveBeenCalledWith({ "t-a": "mike" })
    expect(reorderAgentsMock).not.toHaveBeenCalled()
    expect(setAgentSortMock).not.toHaveBeenCalled()
  })

  it("a terminal drop from name mode keeps the displayed order and flips to manual", () => {
    render(<FlatAgentList handlers={handlers} />)
    // Dragging t-z onto t-a's displayed slot puts it right under alpha.
    drop(listDragEnd(), "terminal:t-z", "terminal:t-a")
    expect(setAgentSortMock).toHaveBeenCalledWith("manual")
    expect(reorderAgentsMock).toHaveBeenCalledWith(["alpha", "mike", "zeta", "gone"])
    expect(placeTerminalsInListMock).toHaveBeenCalledWith({ "t-z": "alpha", "t-a": "alpha" })
    expect(reorderTerminalsMock).not.toHaveBeenCalled()
  })

  it("a no-op drop (same slot) neither reorders nor flips to manual", () => {
    render(<FlatAgentList handlers={handlers} />)
    drop(listDragEnd(), "agent:alpha", "agent:alpha")
    expect(setAgentSortMock).not.toHaveBeenCalled()
    expect(reorderAgentsMock).not.toHaveBeenCalled()
  })

})

// The PR chip is an anchor whose click handler ALSO calls window.open (the
// anchor is nested inside the row's button, where relying on the native default
// alone is not dependable). Exactly one of the two may run, or the click opens
// two tabs.
describe("FlatAgentList PR chip", () => {
  it("opens the PR once, suppressing the anchor's own navigation", () => {
    const open = vi.fn()
    vi.stubGlobal("open", open)
    mockState = makeState("name")
    mockState.spine!.sessions[0].pr = {
      number: 42,
      url: "https://github.com/o/r/pull/42",
      title: "Some PR",
      state: "open",
    } as SessionView["pr"]
    render(<FlatAgentList handlers={handlers} />)
    const chip = screen.getByLabelText("Pull request #42, open")
    const click = new MouseEvent("click", { bubbles: true, cancelable: true })
    fireEvent(chip, click)
    expect(open).toHaveBeenCalledTimes(1)
    // Unprevented, the browser follows the `target="_blank"` href as well and
    // the user gets a second tab.
    expect(click.defaultPrevented).toBe(true)
  })

  it("does not select the agent when the PR chip is clicked", () => {
    vi.stubGlobal("open", vi.fn())
    mockState = makeState("name")
    mockState.spine!.sessions[0].pr = {
      number: 42,
      url: "https://github.com/o/r/pull/42",
      title: "Some PR",
      state: "open",
    } as SessionView["pr"]
    render(<FlatAgentList handlers={handlers} />)
    handlers.onSelectSession.mockClear()
    fireEvent.click(screen.getByLabelText("Pull request #42, open"))
    expect(handlers.onSelectSession).not.toHaveBeenCalled()
  })

  it("shows the number with one pull request and the shown one plus a count with several, colored by the shown one", () => {
    const open = vi.fn()
    vi.stubGlobal("open", open)
    mockState = makeState("name")
    const shown = {
      number: 418,
      url: "https://github.com/o/r/pull/418",
      title: "Store every tab",
      state: "draft",
    } as NonNullable<SessionView["pr"]>
    mockState.spine!.sessions[0].pr = shown
    mockState.spine!.sessions[0].prs = [shown]
    const { unmount } = render(<FlatAgentList handlers={handlers} />)
    expect(screen.getByLabelText("Pull request #418, draft").textContent).toBe("#418")
    unmount()

    mockState.spine!.sessions[0].prs = [
      shown,
      { ...shown, number: 77, state: "open", url: "https://github.com/o/r/pull/77" },
      { ...shown, number: 415, state: "merged", url: "https://github.com/o/r/pull/415" },
    ]
    render(<FlatAgentList handlers={handlers} />)
    const badge = screen.getByLabelText("Pull request #418, draft, and 2 more")
    expect(badge.textContent).toBe("#418 +2")
    expect(badge.className).toContain("text-dux-pr-draft")
    fireEvent.click(badge)
    expect(open).toHaveBeenCalledWith("https://github.com/o/r/pull/418", "_blank", "noopener")
  })
})

// The agent menu's editor entries: the in-app item is renamed to
// distinguish surfaces and hidden on phones (where the overlay cannot open,
// so it was a dead no-op), and a new-tab item opens the standalone editor
// address. Every item keeps a leading icon.
describe("FlatAgentList editor menu entries", () => {
  async function openFirstAgentMenu() {
    render(<FlatAgentList handlers={handlers} />)
    fireEvent.click(screen.getAllByLabelText("Session actions")[0])
    await screen.findByRole("menu")
  }

  it("renames the in-app item and hides it on phones via CSS", async () => {
    await openFirstAgentMenu()
    const here = screen
      .getByText("Open editor here")
      .closest('[role="menuitem"]')
    expect(here).not.toBeNull()
    expect(here!.className).toContain("max-md:hidden")
  })

  it("offers Open editor in new tab as a REAL anchor to the standalone address", async () => {
    // An anchor, not a window.open handler, so middle-click and
    // ctrl/cmd-click keep their native new-tab semantics, matching the
    // editor header's affordance.
    const open = vi.fn()
    vi.stubGlobal("open", open)
    await openFirstAgentMenu()
    const item = screen
      .getByText("Open editor in new tab")
      .closest('[role="menuitem"]')
    expect(item).not.toBeNull()
    // Always available, phones included: it is the ONLY editor entry there.
    expect(item!.className).not.toContain("max-md:hidden")
    expect(item!.tagName).toBe("A")
    // The first displayed agent is Alpha (name sort in makeState("name")).
    expect(item!.getAttribute("href")).toBe("#/editor/agent/alpha")
    expect(item!.getAttribute("target")).toBe("_blank")
    expect(item!.getAttribute("rel")).toBe("opener")
    fireEvent.click(item!)
    expect(open).not.toHaveBeenCalled()
  })
})

// The TERMINAL row menu's editor entries. A terminal gets an editor too,
// rooted at the directory it was spawned in, and the two items follow the
// agent-row idiom exactly. Which addresses they point at is decided by the
// terminal's OWNER: one spawned in an agent's worktree is sent to that agent's
// editor, because it is the same files with the full git surface.
describe("FlatAgentList terminal editor menu entries", () => {
  async function openTerminalMenu(index = 0) {
    render(<FlatAgentList handlers={handlers} />)
    fireEvent.click(screen.getAllByLabelText("Terminal actions")[index])
    await screen.findByRole("menu")
  }

  it("offers both items, with the in-app one hidden on phones", async () => {
    await openTerminalMenu()
    const here = screen
      .getByText("Open editor here")
      .closest('[role="menuitem"]')
    expect(here).not.toBeNull()
    expect(here!.className).toContain("max-md:hidden")
    const tab = screen
      .getByText("Open editor in new tab")
      .closest('[role="menuitem"]')
    expect(tab).not.toBeNull()
    expect(tab!.tagName).toBe("A")
    expect(tab!.getAttribute("target")).toBe("_blank")
    expect(tab!.getAttribute("rel")).toBe("opener")
    expect(tab!.className).not.toContain("max-md:hidden")
  })

  it("gives a PROJECT terminal and a STANDALONE terminal their own rooted addresses", async () => {
    mockState = {
      ...makeState("name"),
      spine: {
        ...makeState("name").spine,
        terminals: [
          makeTerminal({
            id: "t-p",
            label: "proj",
            owner: { kind: "project", project_id: "p1" },
          }),
          makeTerminal({
            id: "t-s",
            label: "solo",
            owner: { kind: "standalone", cwd_label: "~" },
          }),
        ],
      },
    } as DuxState
    await openTerminalMenu(0)
    expect(
      screen
        .getByText("Open editor in new tab")
        .closest('[role="menuitem"]')!
        .getAttribute("href"),
    ).toBe("#/editor/project/p1/terminal/t-p")
    cleanup()
    await openTerminalMenu(1)
    expect(
      screen
        .getByText("Open editor in new tab")
        .closest('[role="menuitem"]')!
        .getAttribute("href"),
    ).toBe("#/editor/terminal/t-s")
  })
})

// "ATTACH A FILE…" IN THE ROW MENUS: the desktop and keyboard-only path into
// the upload journey, which before this had none (the only non-drag entry was
// pasting an image). It is borrowed from the pane rather than owned by the row,
// because the upload has to travel through the pane's own gated connection and
// land in its own sink.
describe("FlatAgentList attach-a-file entries", () => {
  const item = () => screen.queryByText("Attach a file…")

  async function openAgentMenu() {
    render(<FlatAgentList handlers={handlers} />)
    fireEvent.click(screen.getAllByLabelText("Session actions")[0])
    await screen.findByRole("menu")
  }

  async function openTerminalMenu() {
    render(<FlatAgentList handlers={handlers} />)
    fireEvent.click(screen.getAllByLabelText("Terminal actions")[0])
    await screen.findByRole("menu")
  }

  afterEach(async () => {
    const mod = await import("@/lib/attachRegistry")
    mod.resetAttachCapabilities()
  })

  // HIDDEN, not disabled, when no pane is mounted: the row-menu convention is
  // that an inert item does not appear at all.
  it("is absent from the agent menu while no pane of that agent is mounted", async () => {
    await openAgentMenu()
    expect(item()).toBeNull()
  })

  it("appears in the agent menu once one of its panes publishes it", async () => {
    const attach = vi.fn()
    const mod = await import("@/lib/attachRegistry")
    // The first displayed agent is Alpha (name sort), and this fixture gives
    // every session a slot tab id equal to its own id, which is what a mounted
    // pane registers under. A real slot tab id is generated and is not the
    // session id.
    mod.registerAttachCapability("alpha", attach)
    await openAgentMenu()
    fireEvent.click(item()!)
    expect(attach).toHaveBeenCalledTimes(1)
  })

  it("does not borrow another agent's pane", async () => {
    const mod = await import("@/lib/attachRegistry")
    mod.registerAttachCapability("zeta", vi.fn())
    await openAgentMenu()
    expect(item()).toBeNull()
  })

  it("is absent from a terminal menu with no mounted pane, and present with one", async () => {
    await openTerminalMenu()
    expect(item()).toBeNull()
    cleanup()
    const attach = vi.fn()
    const mod = await import("@/lib/attachRegistry")
    // The first displayed terminal row in this fixture is "bash" (t-a).
    mod.registerAttachCapability("t-a", attach)
    await openTerminalMenu()
    fireEvent.click(item()!)
    expect(attach).toHaveBeenCalledTimes(1)
  })
})

// THE ROW MENU IS THE COMPUTER'S HOME FOR THE PANE'S INPUT GROUP. Typing
// directly in the terminal takes the whole bottom bar away, so the controls
// have to live in a menu that is always reachable. On this surface that is the
// pane's own row menu, and these pin that the desktop half is really there.
describe("FlatAgentList input group in the row menus", () => {
  const label = () => screen.queryByText("Input")
  const wayBack = () => screen.queryByText("Use virtual input")

  async function openAgentMenu() {
    render(<FlatAgentList handlers={handlers} />)
    fireEvent.click(screen.getAllByLabelText("Session actions")[0])
    await screen.findByRole("menu")
  }

  async function openTerminalMenu() {
    render(<FlatAgentList handlers={handlers} />)
    fireEvent.click(screen.getAllByLabelText("Terminal actions")[0])
    await screen.findByRole("menu")
  }

  afterEach(async () => {
    const attach = await import("@/lib/attachRegistry")
    attach.resetAttachCapabilities()
    const group = await import("@/lib/paneInputGroup")
    group.resetPaneInputGroups()
  })

  // ONE COMPONENT, TWO ANCHORS. The row's `⋯` and the desktop pane header's
  // open the same body, and both of them stand under a cog: the desktop
  // sidebar's under the header's, the phone hub's under the hub header's own.
  // So the merged body arrives here WITHOUT its Settings drill, which is the
  // one row an anchor decides, and the proof the row is the merged menu is the
  // input group the next test asserts.
  it("opens the merged pane menu, leaving the app menu to the cog above it", async () => {
    await openAgentMenu()
    const items = screen.getAllByRole("menuitem").map((el) => el.textContent)
    expect(items.some((t) => t?.includes("Rename agent…"))).toBe(true)
    expect(items.some((t) => t?.includes("Settings"))).toBe(false)
  })

  it("carries the group, labelled, once the agent's pane publishes one", async () => {
    const mod = await import("@/lib/paneInputGroup")
    // The first displayed agent is Alpha (name sort), and this fixture gives
    // every session a slot tab id equal to its own id, which is what a mounted
    // pane registers under. A real slot tab id is generated and is not the
    // session id.
    mod.registerPaneInputGroup("alpha", {
      surfaceSwitch: true,
      keysToggle: false,
    })
    await openAgentMenu()
    expect(label()).toBeTruthy()
    expect(wayBack()).toBeTruthy()
  })

  // ABSENT, NEVER DISABLED: a switch the setting has decided is not offered at
  // all, since a press could not take effect.
  it("leaves the switch out while the pane does not offer it", async () => {
    const mod = await import("@/lib/paneInputGroup")
    mod.registerPaneInputGroup("alpha", {
      surfaceSwitch: false,
      keysToggle: false,
    })
    await openAgentMenu()
    expect(wayBack()).toBeNull()
    // Nothing of its own to say and no attach to borrow, so no label and no
    // separator either.
    expect(label()).toBeNull()
  })

  it("renders no group at all for an agent with no mounted pane", async () => {
    await openAgentMenu()
    expect(label()).toBeNull()
    expect(wayBack()).toBeNull()
  })

  it("does not borrow another agent's pane", async () => {
    const mod = await import("@/lib/paneInputGroup")
    mod.registerPaneInputGroup("zeta", {
      surfaceSwitch: true,
      keysToggle: false,
    })
    await openAgentMenu()
    expect(wayBack()).toBeNull()
  })

  // THE ID CONTRACT, from the menu's side: an agent's panes are its session-slot
  // id AND every tab id, and whichever one is mounted answers. A shell that
  // handed its pane a tab id while the menu scanned only the session id would
  // leave the way back unreachable for every extra tab.
  it("reads an EXTRA tab's pane, not only the slot tab's", async () => {
    mockState = {
      ...makeState("name"),
      spine: {
        ...makeState("name").spine,
        sessions: (makeState("name").spine!.sessions as SessionView[]).map((s) =>
          s.id === "alpha"
            ? ({
                ...s,
                tabs: [{ id: "alpha" }, { id: "alpha-2" }],
              } as SessionView)
            : s,
        ),
      },
    } as DuxState
    const mod = await import("@/lib/paneInputGroup")
    mod.registerPaneInputGroup("alpha-2", {
      surfaceSwitch: true,
      keysToggle: false,
    })
    await openAgentMenu()
    expect(wayBack()).toBeTruthy()
  })

  it("carries the group in a terminal's row menu too, under its one id", async () => {
    await openTerminalMenu()
    expect(label()).toBeNull()
    cleanup()
    const mod = await import("@/lib/paneInputGroup")
    // The first displayed terminal row in this fixture is "bash" (t-a).
    mod.registerPaneInputGroup("t-a", {
      surfaceSwitch: true,
      keysToggle: false,
    })
    await openTerminalMenu()
    expect(label()).toBeTruthy()
    expect(wayBack()).toBeTruthy()
  })
})

// The Agents header carries the sort control and no + of its own: creating
// lives behind the launcher corner.
describe("FlatAgentList Agents header", () => {
  it("offers no creation button beside the sort trigger", () => {
    render(<FlatAgentList handlers={handlers} />)
    const sort = screen.getByRole("button", { name: "Sort agents" })
    expect(sort.parentElement!.querySelectorAll("button")).toHaveLength(1)
    expect(screen.queryByRole("button", { name: "New agent" })).toBeNull()
  })

  // The toaster on a phone starts below every `data-toast-clear` box that
  // hangs from the top of the screen.
  it("is chrome a phone's toast sits below, its sort and search included", () => {
    render(<FlatAgentList handlers={handlers} />)
    const sort = screen.getByRole("button", { name: "Sort agents" })
    const chrome = sort.closest("[data-toast-clear]")
    expect(chrome).not.toBeNull()
    expect(chrome!.contains(screen.getByRole("searchbox"))).toBe(true)
  })

  it("hides the sort trigger when there is no agent to sort", () => {
    mockState = {
      ...makeState("name"),
      spine: {
        projects: [{ id: "p1", name: "Repo" }],
        terminals: [],
        sessions: [],
        sidebar: {
          groups: [{ project_id: "p1", name: "Repo", orphaned: false }],
          agentless_start: null,
        },
      },
    } as unknown as DuxState
    render(<FlatAgentList handlers={handlers} />)
    expect(screen.queryByRole("button", { name: "Sort agents" })).toBeNull()
    // The empty state's hero is the one way forward on screen.
    expect(screen.getAllByRole("button", { name: /^new agent$/i })).toHaveLength(
      1,
    )
  })
})

describe("FlatAgentList sort control", () => {
  it("reads a static Sort and names the mode in its tooltip instead", () => {
    mockState = makeState("updated")
    render(<FlatAgentList handlers={handlers} />)
    const trigger = screen.getByRole("button", { name: "Sort agents" })
    // Never the mode name: the full label plus the + overflows a narrow
    // sidebar, and a control that changes width when used is its own annoyance.
    expect(trigger.textContent).toBe("Sort")
    expect(screen.queryByText("Recently updated")).toBeNull()
  })

  // jsdom cannot evaluate a container query, so the fold is read from the
  // word's own classes against the header's container, which it must name.
  it("folds its word away in a narrow sidebar, leaving its icon and chevron", () => {
    render(<FlatAgentList handlers={handlers} />)
    const trigger = screen.getByRole("button", { name: "Sort agents" })
    const word = screen.getByText("Sort")
    const header = trigger.closest('[class*="@container/"]')
    const container = /@container\/([\w-]+)/.exec(header?.className ?? "")?.[1]
    expect(container, "the header names a container").toBeDefined()
    expect(word.className.split(/\s+/)).toContain(`@max-[15rem]/${container}:sr-only`)
    expect(trigger.querySelectorAll("svg")).toHaveLength(2)
  })

  it("checkmarks the active mode in the menu", async () => {
    mockState = makeState("created")
    render(<FlatAgentList handlers={handlers} />)
    fireEvent.click(screen.getByRole("button", { name: "Sort agents" }))
    await screen.findByRole("menu")
    const active = screen
      .getAllByRole("menuitem")
      .find((i) => i.textContent === "Recently created")!
    expect(active.querySelector("svg.lucide-check")).toBeTruthy()
  })

  // The web never OFFERS name_desc (only the TUI cycles into it), so without
  // this row a TUI-set name_desc would be a menu of five unticked rows.
  it("appends the TUI-only Name (Z to A) row while it is the active mode", async () => {
    mockState = makeState("name_desc")
    render(<FlatAgentList handlers={handlers} />)
    fireEvent.click(screen.getByRole("button", { name: "Sort agents" }))
    await screen.findByRole("menu")
    const rows = screen.getAllByRole("menuitem")
    const zToA = rows.find((i) => i.textContent === "Name (Z to A)")!
    expect(zToA).toBeTruthy()
    expect(zToA.querySelector("svg.lucide-check")).toBeTruthy()
    expect(
      rows.filter((i) => i.querySelector("svg.lucide-check")),
    ).toHaveLength(1)
  })

  it("leaves it out in every mode the web can reach", async () => {
    render(<FlatAgentList handlers={handlers} />)
    fireEvent.click(screen.getByRole("button", { name: "Sort agents" }))
    await screen.findByRole("menu")
    expect(
      screen.getAllByRole("menuitem").map((i) => i.textContent),
    ).toEqual([
      "Active first",
      "Recently updated",
      "Recently created",
      "Name (A to Z)",
      "Manual order",
    ])
  })
})

// The Inactive count sits in its pill right after the section word; right edges
// carry controls only.
describe("FlatAgentList section counters", () => {
  it("keeps the Inactive count in its pill", () => {
    render(<FlatAgentList handlers={handlers} />)
    const pill = screen.getByText("Inactive").nextElementSibling as HTMLElement
    expect(pill.getAttribute("data-slot")).toBe("badge")
    expect(pill.className).not.toContain("ml-auto")
  })
})

// jsdom lays nothing out and has no scrollIntoView, so geometry is stubbed by
// row key: the list's scroller spans 0-200, a row missing from the table sits
// in view at the top, and a row given a far-down rect is below the fold.
describe("FlatAgentList reveals the selected row", () => {
  const scrollIntoView = vi.fn()
  let rects: Record<string, { top: number; bottom: number }>

  function rect(top: number, bottom: number): DOMRect {
    return {
      top,
      bottom,
      left: 0,
      right: 100,
      x: 0,
      y: top,
      width: 100,
      height: bottom - top,
      toJSON: () => ({}),
    } as DOMRect
  }

  beforeEach(() => {
    scrollIntoView.mockClear()
    rects = {}
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(
      function (this: Element) {
        const key = this.getAttribute("data-sidebar-row")
        if (key === null) return rect(0, 200)
        const r = rects[key] ?? { top: 0, bottom: 40 }
        return rect(r.top, r.bottom)
      },
    )
    Element.prototype.scrollIntoView = scrollIntoView
  })

  afterEach(() => {
    vi.restoreAllMocks()
    delete (Element.prototype as Partial<Element>).scrollIntoView
  })

  function scrolledRows(): (string | null)[] {
    return scrollIntoView.mock.contexts.map((el) =>
      (el as Element).getAttribute("data-sidebar-row"),
    )
  }

  it("scrolls an off-screen row into view when it becomes the selection", () => {
    rects["agent:mike"] = { top: 600, bottom: 640 }
    const { rerender } = render(<FlatAgentList handlers={handlers} />)
    expect(scrollIntoView).not.toHaveBeenCalled()

    mockState = {
      ...mockState,
      selectedTarget: { kind: "agent", sessionId: "mike", tabId: "mike" },
    }
    rerender(<FlatAgentList handlers={handlers} />)
    expect(scrolledRows()).toEqual(["agent:mike"])
    expect(scrollIntoView).toHaveBeenCalledWith({ block: "nearest" })
  })

  it("scrolls to a just-created terminal once its row appears", () => {
    const { rerender } = render(<FlatAgentList handlers={handlers} />)
    // Selected before the workspace push that carries its row.
    mockState = {
      ...mockState,
      selectedTarget: { kind: "terminal", terminalId: "t-new" },
    } as DuxState
    rerender(<FlatAgentList handlers={handlers} />)
    expect(scrollIntoView).not.toHaveBeenCalled()

    rects["terminal:t-new"] = { top: 900, bottom: 940 }
    mockState = {
      ...mockState,
      spine: {
        ...mockState.spine!,
        terminals: [
          ...mockState.spine!.terminals,
          makeTerminal({ id: "t-new", label: "fish", sort_order: 3 }),
        ],
      },
    } as DuxState
    rerender(<FlatAgentList handlers={handlers} />)
    expect(scrolledRows()).toEqual(["terminal:t-new"])
  })

  it("scrolls to a just-created agent once its row appears", () => {
    mockState = {
      ...mockState,
      selectedTarget: { kind: "agent", sessionId: "newbie", tabId: "newbie" },
    }
    const { rerender } = render(<FlatAgentList handlers={handlers} />)
    expect(scrollIntoView).not.toHaveBeenCalled()

    rects["agent:newbie"] = { top: 700, bottom: 740 }
    mockState = {
      ...mockState,
      spine: {
        ...mockState.spine!,
        sessions: [
          ...mockState.spine!.sessions,
          makeSession({ id: "newbie", title: "Newbie" }),
        ],
      },
    }
    rerender(<FlatAgentList handlers={handlers} />)
    expect(scrolledRows()).toEqual(["agent:newbie"])
  })

  it("leaves an already-visible selected row where it is", () => {
    rects["agent:alpha"] = { top: 40, bottom: 80 }
    const { rerender } = render(<FlatAgentList handlers={handlers} />)
    mockState = {
      ...mockState,
      selectedTarget: { kind: "agent", sessionId: "alpha", tabId: "alpha" },
    }
    rerender(<FlatAgentList handlers={handlers} />)
    expect(scrollIntoView).not.toHaveBeenCalled()
  })

  // The scroller (0-200) carries the fade depth as its scroll padding, as
  // `ScrollList` sets it, and reports a scroll position of `scrollTop`
  // within 1000px of content.
  function selectAlphaInFadingList(scrollTop: number) {
    const { rerender } = render(<FlatAgentList handlers={handlers} />)
    const scroller = screen.getByText("Alpha").closest(".overflow-y-auto") as HTMLElement
    scroller.style.setProperty("scroll-padding-top", "40px")
    scroller.style.setProperty("scroll-padding-bottom", "40px")
    Object.defineProperty(scroller, "scrollTop", { value: scrollTop })
    Object.defineProperty(scroller, "scrollHeight", { value: 1000 })
    Object.defineProperty(scroller, "clientHeight", { value: 200 })
    mockState = {
      ...mockState,
      selectedTarget: { kind: "agent", sessionId: "alpha", tabId: "alpha" },
    }
    rerender(<FlatAgentList handlers={handlers} />)
  }

  it("treats a selected row under the top fade as out of view", () => {
    rects["agent:alpha"] = { top: 10, bottom: 50 }
    selectAlphaInFadingList(300)
    expect(scrolledRows()).toEqual(["agent:alpha"])
  })

  it("treats a selected row under the bottom fade as out of view", () => {
    rects["agent:alpha"] = { top: 150, bottom: 190 }
    selectAlphaInFadingList(300)
    expect(scrolledRows()).toEqual(["agent:alpha"])
  })

  it("leaves a row at the top of a list scrolled to the top, where nothing fades", () => {
    rects["agent:alpha"] = { top: 10, bottom: 50 }
    selectAlphaInFadingList(0)
    expect(scrollIntoView).not.toHaveBeenCalled()
  })

  it("does not scroll again on a workspace push that keeps the selection", () => {
    rects["agent:mike"] = { top: 600, bottom: 640 }
    mockState = {
      ...mockState,
      selectedTarget: { kind: "agent", sessionId: "mike", tabId: "mike" },
    }
    const { rerender } = render(<FlatAgentList handlers={handlers} />)
    expect(scrollIntoView).toHaveBeenCalledTimes(1)

    // The user scrolls away, then pushes arrive: new session data, a new
    // target object for the same agent (another tab of it), a new terminal.
    for (let i = 0; i < 3; i += 1) {
      mockState = {
        ...mockState,
        selectedTarget: { kind: "agent", sessionId: "mike", tabId: `tab-${i}` },
        spine: {
          ...mockState.spine!,
          sessions: mockState.spine!.sessions.map((s) =>
            s.id === "mike" ? { ...s, working: i % 2 === 0 } : s,
          ),
          terminals: [
            ...mockState.spine!.terminals,
            makeTerminal({ id: `t-push-${i}`, sort_order: 10 + i }),
          ],
        },
      }
      rerender(<FlatAgentList handlers={handlers} />)
    }
    expect(scrollIntoView).toHaveBeenCalledTimes(1)
  })

  // "Gone" is exited, so its row waits inside the collapsed Inactive tail.
  function selectHiddenQuietAgent() {
    rects["agent:gone"] = { top: 800, bottom: 840 }
    mockState = {
      ...mockState,
      selectedTarget: { kind: "agent", sessionId: "gone", tabId: "gone" },
    }
    render(<FlatAgentList handlers={handlers} />)
    expect(screen.queryByText("Gone")).toBeNull()
    expect(scrollIntoView).not.toHaveBeenCalled()
  }

  // The tail opens without the list itself re-rendering, so the row is found
  // by the mutation observer, whose callback runs as a microtask.
  it("reveals a hidden selected row when the user opens its section", async () => {
    selectHiddenQuietAgent()
    fireEvent.click(screen.getByText("Inactive"))
    await act(async () => {})
    expect(scrolledRows()).toEqual(["agent:gone"])
  })

  it("never moves a list the user scrolled while the selected row was hidden", async () => {
    selectHiddenQuietAgent()
    const scroller = screen.getByText("Inactive").closest(".overflow-y-auto")!
    fireEvent.scroll(scroller)
    fireEvent.click(screen.getByText("Inactive"))
    await act(async () => {})
    expect(screen.getByText("Gone")).toBeTruthy()
    expect(scrollIntoView).not.toHaveBeenCalled()
  })
})

// An empty workspace is exactly where the next click should be ON SCREEN, so
// the empty state carries a real button rather than a sentence pointing at a
// control somewhere else.
describe("FlatAgentList empty state", () => {
  function emptyState(projects: { id: string; name: string }[]): DuxState {
    return {
      ...makeState("name"),
      spine: {
        projects,
        terminals: [],
        sessions: [],
        sidebar: {
          groups: projects.map((p) => ({
            project_id: p.id,
            name: p.name,
            orphaned: false,
          })),
          agentless_start: null,
        },
      },
    } as unknown as DuxState
  }

  it("offers a New agent button that opens the picker", () => {
    mockState = emptyState([{ id: "p1", name: "Repo" }])
    render(<FlatAgentList handlers={handlers} />)
    expect(screen.getByText("No agents yet")).toBeTruthy()
    const button = screen.getByRole("button", { name: /^new agent$/i })
    // The touch floor, matching the launcher corner.
    expect(button.className).toContain("max-md:min-h-10")
    fireEvent.click(button)
    expect(openNewAgentPickerMock).toHaveBeenCalledWith("new")
  })

  // Only on a confirmed zero: the one state where a new agent has nothing
  // to pick.
  it("flips to Add project when there is no project to make an agent in", () => {
    mockState = emptyState([])
    render(<FlatAgentList handlers={handlers} />)
    expect(screen.queryByRole("button", { name: /^new agent$/i })).toBeNull()
    fireEvent.click(screen.getByRole("button", { name: /^add project$/i }))
    expect(openAddProjectMock).toHaveBeenCalledOnce()
    expect(openNewAgentPickerMock).not.toHaveBeenCalled()
  })

  it("keeps the onboarding state ahead of an empty search result", () => {
    mockState = {
      ...emptyState([{ id: "p1", name: "Repo" }]),
      agentSearch: "missing",
    } as DuxState
    render(<FlatAgentList handlers={handlers} />)
    expect(screen.getByText("No agents yet")).toBeTruthy()
    expect(screen.queryByText(/Nothing matches/)).toBeNull()
  })

  it("never says No agents yet and offers nothing needing the workspace when initial workspace read failed, then shows the list once it arrives", () => {
    mockState = {
      ...makeState("name"),
      spine: null,
      workspaceError: "dux's engine could not be reached. Try again in a moment.",
    } as unknown as DuxState
    const { rerender } = render(<FlatAgentList handlers={handlers} />)
    expect(screen.getByRole("alert").textContent).toBe(
      "dux's engine could not be reached. Try again in a moment.",
    )
    expect(screen.queryByText("No agents yet")).toBeNull()
    expect(screen.queryByRole("button", { name: /^new agent$/i })).toBeNull()
    expect(screen.queryByRole("button", { name: /^add project$/i })).toBeNull()
    expect(screen.queryByLabelText("Search agents and terminals")).toBeNull()

    mockState = { ...makeState("name"), workspaceError: null } as unknown as DuxState
    rerender(<FlatAgentList handlers={handlers} />)
    expect(screen.queryByRole("alert")).toBeNull()
    expect(screen.getByText("Alpha")).toBeTruthy()
  })
})

describe("FlatAgentList search result state", () => {
  it("replaces all sortable sections with the unmatched-query message", () => {
    mockState = {
      ...makeState("name"),
      agentSearch: "definitely absent",
    } as DuxState
    render(<FlatAgentList handlers={handlers} />)
    // The query is a chip, not a quotation.
    expect(screen.getByText("definitely absent").tagName).toBe("CODE")
    expect(screen.getByText(/Nothing matches/).textContent).toBe(
      "Nothing matches definitely absent.",
    )
    expect(screen.queryByText("Terminals")).toBeNull()
    expect(screen.queryByText("Inactive")).toBeNull()
    expect(dragEndHandlers).toHaveLength(0)
  })
})

// Line two carries text in two faces (a mono folder label beside sans state
// words) and boxes with no text at all (the dot, the project glyph). Baseline
// is the only alignment that keeps them on one line through a font change, so
// these pin the alignment classes on the SHARED pieces both row kinds render:
// nothing else jsdom can check, since it computes no layout.
describe("FlatAgentList line two alignment", () => {
  function lineTwo(word: string): HTMLElement {
    const el = screen.getByText(word).parentElement
    if (!el) throw new Error(`no line two around "${word}"`)
    return el
  }

  it("aligns an agent row's line two on one baseline", () => {
    const state = makeState("name")
    state.spine!.sessions = [
      makeSession({ id: "alpha", title: "Alpha" }),
      {
        ...makeSession({ id: "notes", title: "Notes" }),
        workspace: {
          kind: "folder",
          folder_path: "/home/someone/work/notes",
          folder_label: "~/work/notes",
          repo_status: "no_repo",
          quiet_reason: "This folder has no git repository.",
        },
      } as SessionView,
    ]
    // The project terminals would name the project on their own rows.
    state.spine!.terminals = []
    mockState = state
    render(<FlatAgentList handlers={handlers} />)

    // The managed row's project tag.
    const managed = screen.getByText("Repo").closest("span")!.parentElement!
    expect(managed.className).toContain("items-baseline")
    // `self-center` here would opt the whole tag out of the row's baseline.
    expect(managed.className).not.toContain("self-center")
    expect(managed.className).not.toContain("items-center")
    // The glyph is the one centered thing: an icon has no baseline to sit on.
    expect(managed.querySelector("svg")!.getAttribute("class")).toContain(
      "self-center",
    )

    // The standalone row: the mono folder label rides the same baseline.
    const solo = screen.getByText("notes").closest("span")!.parentElement!
    expect(solo.className).toContain("items-baseline")
    expect(solo.className).not.toContain("self-center")

    // Both tags hang off a baseline-aligned line-two container.
    for (const container of [managed.parentElement!, solo.parentElement!]) {
      expect(container.className).toContain("items-baseline")
      expect(container.className).not.toContain("items-center")
    }
  })

  it("aligns a terminal row's line two on the same baseline", () => {
    const base = makeState("name")
    mockState = {
      ...base,
      spine: {
        ...base.spine,
        terminals: [
          makeTerminal({
            id: "t-owned",
            label: "owned",
            owner: { kind: "project", project_id: "p2" },
          }),
          makeTerminal({
            id: "t-solo",
            label: "solo",
            owner: { kind: "standalone", cwd_label: "~/play" },
          }),
        ],
      },
    } as DuxState
    render(<FlatAgentList handlers={handlers} />)

    const owned = screen.getByText("p2").closest("span")!.parentElement!
    const solo = screen.getByText("play").closest("span")!.parentElement!
    for (const tag of [owned, solo]) {
      expect(tag.className).toContain("items-baseline")
      expect(tag.className).not.toContain("items-center")
      expect(tag.parentElement!.className).toContain("items-baseline")
      expect(tag.parentElement!.className).not.toContain("items-center")
    }
  })

  // A terminal row is an agent row: both render the SAME state-word component,
  // so the two can never drift in tone or in motion.
  it("renders the state word the same way on both row kinds", () => {
    const base = makeState("name")
    mockState = {
      ...base,
      spine: {
        ...base.spine,
        sessions: [makeSession({ id: "alpha", title: "Alpha", working: true })],
        terminals: [makeTerminal({ id: "t-owned", label: "owned" })],
      },
    } as DuxState
    render(<FlatAgentList handlers={handlers} />)

    for (const el of [screen.getByText("Working"), screen.getByText("Idle")]) {
      expect(el.className).toContain("shrink-0")
      // Nothing may nudge the word off the line the rest of line two sits on.
      expect(el.className).not.toMatch(/translate|self-|align-|mt-|pt-/)
    }
    // A resting word carries the one-shot swap fade; a working one carries the
    // pulse in its place, since only one `animation` shorthand can win.
    expect(screen.getByText("Idle").className).toContain(
      "motion-safe:animate-state-word",
    )
    expect(screen.getByText("Working").className).toContain(
      "motion-safe:animate-working-pulse",
    )
    expect(lineTwo("Working").className).toContain("items-baseline")
    expect(lineTwo("Idle").className).toContain("items-baseline")
  })

  // The swap animation is the one thing that CAN move the word after layout is
  // settled, and it did: a 3px rise left the word below its own line for the
  // first fraction of a second after every state change, which is exactly what
  // a screenshot of a busy sidebar catches. Fade only, forever.
  it("swaps the state word with a fade that never moves it", async () => {
    // Read as text: the bundler hands back a processed stylesheet, and what is
    // being pinned is the authored keyframe. Vitest runs with the web project
    // as its root.
    const { readFileSync } = await import("node:fs")
    const css = readFileSync(`${process.cwd()}/src/index.css`, "utf8")
    const frames = /@keyframes state-word-swap\s*\{([\s\S]*?)\n\}/.exec(css)
    expect(frames).toBeTruthy()
    expect(frames![1]).toContain("opacity")
    expect(frames![1]).not.toMatch(/transform|translate|top:|margin/)
  })
})

// The row ⋯ trigger is hover-revealed, and a finger has no hover. Its escape
// hatch is the coarse pointer, not the viewport-width breakpoint: a landscape
// tablet gets the desktop layout with a finger for a pointer. The classes below
// are asserted rather than measured because jsdom evaluates no media query;
// what a class assertion CAN pin is that the coarse-pointer override is
// present and that the mouse's own rules are untouched.
describe("FlatAgentList row actions on a coarse pointer", () => {
  function wrapperOf(label: string): HTMLElement {
    const trigger = screen.getAllByLabelText(label)[0]
    const wrapper = trigger.closest("div")
    if (!wrapper) throw new Error(`no wrapper for ${label}`)
    return wrapper
  }

  it("always reveals the agent row's ⋯ where the pointer is coarse", () => {
    render(<FlatAgentList handlers={handlers} />)
    const wrapper = wrapperOf("Session actions")
    expect(wrapper.className).toContain("pointer-coarse:max-w-none")
    expect(wrapper.className).toContain("pointer-coarse:opacity-100")
  })

  it("always reveals the terminal row's ⋯ where the pointer is coarse", () => {
    render(<FlatAgentList handlers={handlers} />)
    const wrapper = wrapperOf("Terminal actions")
    expect(wrapper.className).toContain("pointer-coarse:max-w-none")
    expect(wrapper.className).toContain("pointer-coarse:opacity-100")
  })

  it("leaves the mouse's resting and reveal rules exactly as they were", () => {
    render(<FlatAgentList handlers={handlers} />)
    for (const label of ["Session actions", "Terminal actions"]) {
      const wrapper = wrapperOf(label)
      // Idle: no slot and no paint, so the identity gets the whole row.
      // Revealed by hover, by any focus anywhere in the row, and held open
      // while the menu itself is open.
      expect(wrapper.className).toContain(HOVER_REVEAL)
      expect(wrapper.className).toContain(REVEALED_ON_ANY_FOCUS)
      expect(wrapper.parentElement!.classList).toContain(REVEAL_ROW)
    }
  })

  // The phone's own layout does not move: below the breakpoint the wrapper
  // already held its slot open, so the coarse override adds paint and no
  // width. The trigger cannot squeeze the identity either way, because it
  // never grows (`shrink-0`) and the name truncates instead.
  it("adds no width to a phone row, where the slot was already open", () => {
    render(<FlatAgentList handlers={handlers} />)
    for (const label of ["Session actions", "Terminal actions"]) {
      const cls = wrapperOf(label).className
      expect(cls).toContain("max-md:max-w-none")
      expect(cls).toContain("shrink-0")
    }
  })
})

// The row ⋯ trigger's keyboard focus ring. jsdom cannot lay out or evaluate a
// media query, so what is pinned is the classes that decide the geometry: the
// ring is drawn by the square trigger itself (the shared Button's ring), the
// reveal wrapper that clips for its width animation lets that ring out while
// the trigger holds keyboard focus instead of shearing its sides off, and no
// revealed width cap is narrower than the 40px coarse-pointer trigger.
describe("FlatAgentList row ⋯ focus ring", () => {
  const labels = ["Session actions", "Terminal actions"] as const

  function parts(label: string) {
    const trigger = screen.getAllByLabelText(label)[0]
    const wrapper = trigger.parentElement
    if (!wrapper) throw new Error(`no wrapper for ${label}`)
    return { trigger, wrapper }
  }

  it("draws the ring on the trigger, never on its wrapper", () => {
    render(<FlatAgentList handlers={handlers} />)
    for (const label of labels) {
      const { trigger, wrapper } = parts(label)
      expect(trigger.className).toContain("focus-visible:ring-3")
      expect(trigger.className).toContain("focus-visible:ring-ring/50")
      expect(wrapper.className).not.toMatch(/ring/)
    }
  })

  it("keeps the trigger square at every size, the coarse pointer's included", () => {
    render(<FlatAgentList handlers={handlers} />)
    for (const label of labels) {
      const cls = parts(label).trigger.className.split(/\s+/)
      // Width and height only ever move together.
      expect(cls.filter((c) => /(^|:)(w|h|min-w|max-w|flex|basis)-/.test(c))).toEqual([])
      expect(cls).not.toContain("flex-1")
      expect(cls).not.toContain("grow")
      expect(cls).toContain("shrink-0")
      expect(cls).toContain("max-md:size-10")
      expect(cls).toContain("pointer-coarse:size-10")
    }
  })

  it("lets the ring out of the clipping wrapper while the trigger has keyboard focus", () => {
    render(<FlatAgentList handlers={handlers} />)
    for (const label of labels) {
      const cls = parts(label).wrapper.className
      expect(cls).toContain("overflow-hidden")
      expect(cls).toContain("has-[:focus-visible]:overflow-visible")
    }
  })

  it("caps no revealed width below the 40px coarse-pointer trigger", () => {
    render(<FlatAgentList handlers={handlers} />)
    for (const label of labels) {
      const caps = parts(label)
        .wrapper.className.split(/\s+/)
        .map((c) => /^\[--reveal-cap:--spacing\((\d+)\)\]$/.exec(c))
        .filter((m): m is RegExpExecArray => m !== null)
        .map((m) => Number(m[1]))
      expect(caps.length).toBe(1)
      for (const cap of caps) expect(cap).toBeGreaterThanOrEqual(10)
    }
  })
})

describe("FlatAgentList working cue", () => {
  const PULSE = "motion-safe:animate-working-pulse"
  // The glyph pulses and a frame around it bounces: two elements, so the
  // pulse can yield at once without restarting the bounce.
  const BOUNCE = "motion-safe:animate-working-bounce"
  const frameOf = (glyph: Element) => glyph.closest("[data-slot='working-glyph']")!

  // What a screen reader would read off the row: its subtree's text, minus the
  // parts marked aria-hidden.
  function computeName(el: Element): string {
    return [...el.childNodes]
      .map((node) => {
        if (node instanceof HTMLElement || node instanceof SVGElement) {
          return node.getAttribute("aria-hidden") === "true" ? "" : computeName(node)
        }
        return node.textContent ?? ""
      })
      .join("")
  }

  function workingAlpha(): DuxState {
    const base = makeState("name")
    return {
      ...base,
      spine: {
        ...base.spine,
        sessions: [makeSession({ id: "alpha", title: "Alpha", working: true })],
        terminals: [],
      },
    } as DuxState
  }

  // The masked clone the old sweep painted through is gone outright. It is
  // asserted absent rather than merely unlit, because its whole cost was a
  // second copy of every name in the accessibility tree and in find-in-page.
  it("stacks no clone of the name on a working agent row", () => {
    mockState = workingAlpha()
    const { container } = render(<FlatAgentList handlers={handlers} />)

    expect(container.querySelectorAll(".agent-name-shimmer")).toHaveLength(0)
    expect(screen.getAllByText("Alpha")).toHaveLength(1)
    const row = screen.getAllByRole("button").find((el) => /Alpha/.test(computeName(el)))
    expect(row).toBeTruthy()
    expect(computeName(row!).match(/Alpha/g)).toHaveLength(1)
  })

  // The glyph and the word fire on the ONE flag, so they cannot fall out of
  // step, and the name is not part of the cue at all.
  it("bounces and pulses the glyph with the state word on a working agent row", () => {
    mockState = workingAlpha()
    const { container } = render(<FlatAgentList handlers={handlers} />)

    const glyph = container.querySelector("svg.lucide-bot")!
    expect(glyph.getAttribute("class")).toContain(PULSE)
    expect(frameOf(glyph).getAttribute("class")).toContain(BOUNCE)
    // Every stop finishes the bounce at rest, so nothing ever eases the frame
    // back from mid-bounce.
    expect(frameOf(glyph).getAttribute("class")).not.toContain("transition")

    const word = screen.getByText("Working")
    expect(word.className).toContain(PULSE)
    expect(screen.getByText("Alpha").className).not.toContain(PULSE)
  })

  // The dots ride in a reserved slot, and the slot is what keeps the count and
  // the trailing text behind the word from moving as they cycle.
  it("gives the working word a fixed ellipsis slot", () => {
    mockState = workingAlpha()
    const { container } = render(<FlatAgentList handlers={handlers} />)

    const slots = container.querySelectorAll(".working-dots")
    expect(slots).toHaveLength(1)
    expect(slots[0].getAttribute("aria-hidden")).toBe("true")
    // It lives INSIDE the word, so it pulses with it rather than beside it.
    expect(slots[0].parentElement).toBe(screen.getByText("Working"))
  })

  it("leaves a row that is not working steady, with no slot at all", () => {
    const base = makeState("name")
    mockState = {
      ...base,
      spine: {
        ...base.spine,
        sessions: [makeSession({ id: "alpha", title: "Alpha" })],
        terminals: [],
      },
    } as DuxState
    const { container } = render(<FlatAgentList handlers={handlers} />)

    expect(container.querySelectorAll(".working-dots")).toHaveLength(0)
    const glyph = container.querySelector("svg.lucide-bot")!
    expect(glyph.getAttribute("class")).not.toContain(PULSE)
    expect(frameOf(glyph).getAttribute("class")).not.toContain(BOUNCE)
    expect(screen.getByText("Idle").className).not.toContain(PULSE)
  })

  // Attention outranks working, so a row streaming its permission prompt shows
  // the cyan blink and NOTHING else: no pulsing glyph inside that blinking
  // wrapper (two opacity animations there multiply into a dip neither asks
  // for), and no dots growing after a word that does not read "Working".
  it("stands the cue down on a row that is working AND needs attention", () => {
    const base = makeState("name")
    mockState = {
      ...base,
      spine: {
        ...base.spine,
        sessions: [
          makeSession({
            id: "alpha",
            title: "Alpha",
            working: true,
            needs_attention: true,
          }),
        ],
        terminals: [],
      },
    } as DuxState
    const { container } = render(<FlatAgentList handlers={handlers} />)

    const word = screen.getByText("Needs you")
    expect(word.className).not.toContain(PULSE)
    expect(container.querySelectorAll(".working-dots")).toHaveLength(0)

    const glyph = container.querySelector("svg.lucide-bot")!
    expect(glyph.getAttribute("class")).not.toContain(PULSE)
    expect(frameOf(glyph).getAttribute("class")).not.toContain(BOUNCE)
    expect(frameOf(glyph).getAttribute("class")).toContain(
      "motion-safe:animate-attention-pulse",
    )
  })

  // A failed turn nobody has looked at calls the way Needs you does, in red; once
  // somebody has looked, the icon is an idle agent's and only the word stays red.
  it("pulses a failed turn nobody has looked at in red, and rests once somebody has", () => {
    const base = makeState("name")
    const withSession = (over: Partial<SessionView>) =>
      ({
        ...base,
        spine: {
          ...base.spine,
          sessions: [makeSession({ id: "alpha", title: "Alpha", turn_failed: true, ...over })],
          terminals: [],
        },
      }) as DuxState
    mockState = withSession({ working: true, turn_failed_unseen: true })
    const { container, rerender } = render(<FlatAgentList handlers={handlers} />)
    const glyph = () => container.querySelector("svg.lucide-bot")!
    expect(screen.getByText("Failed").className).toContain("text-dux-error")
    expect(screen.getByLabelText("Failed")).toBeTruthy()
    expect(glyph().getAttribute("class")).not.toContain(PULSE)
    expect(frameOf(glyph()).getAttribute("class")).toContain("text-dux-error")
    expect(frameOf(glyph()).getAttribute("class")).toContain(
      "motion-safe:animate-attention-pulse",
    )

    mockState = withSession({ turn_failed_unseen: false })
    rerender(<FlatAgentList handlers={handlers} />)
    expect(screen.getByText("Failed").className).toContain("text-dux-error")
    expect(screen.queryByLabelText("Failed")).toBeNull()
    expect(frameOf(glyph()).getAttribute("class")).not.toContain("animate-attention-pulse")
    expect(frameOf(glyph()).getAttribute("class")).not.toContain("text-dux-error")
  })

  it("pulses a running terminal row the same way", () => {
    const base = makeState("name")
    mockState = {
      ...base,
      spine: {
        ...base.spine,
        sessions: [],
        terminals: [
          makeTerminal({ id: "t-a", label: "bash", foreground_cmd: "vim", working: true }),
        ],
      },
    } as DuxState
    const { container } = render(<FlatAgentList handlers={handlers} />)

    const glyph = container.querySelector("svg.lucide-square-terminal")!
    expect(glyph.getAttribute("class")).toContain(PULSE)
    expect(frameOf(glyph).getAttribute("class")).toContain(BOUNCE)
    const word = screen.getByText("Running")
    expect(word.className).toContain(PULSE)
    expect(word.querySelectorAll(".working-dots")).toHaveLength(1)
    expect(screen.getByText("vim").className).not.toContain(PULSE)
  })

  // The two surfaces paint one cue, so the browser's timing is the terminal
  // UI's timing. Every expected value is DERIVED from the shared constants
  // rather than restated, so moving the period in Rust moves what this demands
  // of the stylesheet instead of quietly passing.
  it("keeps the browser's timing equal to the shared working-cue constants", async () => {
    const { readFileSync } = await import("node:fs")
    const css = readFileSync(`${process.cwd()}/src/index.css`, "utf8")
    const rust = readFileSync(
      `${process.cwd()}/../../dux-core/src/working_cue.rs`,
      "utf8",
    )

    const periodMs = Number(/WORKING_CUE_PERIOD_MS: u64 = (\d+)/.exec(rust)![1])
    const stepMs = Number(/ELLIPSIS_STEP_MS: u64 = (\d+)/.exec(rust)![1])
    const floor = Number(/PULSE_FLOOR: f32 = ([\d.]+)/.exec(rust)![1])
    const period = `${periodMs / 1000}s`
    const states = periodMs / stepMs

    // Both animations run for exactly one period.
    expect(css).toContain(
      `--animate-working-pulse: working-pulse ${period} ease-in-out infinite;`,
    )
    // The glyph's bounce runs four times per pulse, so every pulse boundary is
    // also a bounce boundary: the glyph comes to rest at full opacity AND at
    // its start position on the same frame.
    const bounce = `${periodMs / 4 / 1000}s`
    expect(bounce).toBe("0.4s")
    expect(css).toContain(
      `--animate-working-bounce: working-bounce ${bounce} ease-in-out infinite;`,
    )
    const bob = /@keyframes working-bounce\s*\{([\s\S]*?)\n\}/.exec(css)
    expect(bob).toBeTruthy()
    // It starts and ends on the resting frame, so a stop on a boundary is exact.
    expect(bob![1]).toContain("0%, 100% { transform: translateY(0); }")
    expect(bob![1]).toContain("25% { transform: translateY(-10%); }")
    expect(bob![1]).toContain("75% { transform: translateY(10%); }")
    // Transform only: the pulse owns opacity.
    expect(bob![1]).not.toContain("opacity")
    expect(css).toContain(
      `--animate-working-dots: working-dots ${period} steps(1, end) infinite;`,
    )

    // The pulse dips to the shared floor at the halfway point, and nowhere else.
    const pulse = /@keyframes working-pulse\s*\{([\s\S]*?)\n\}/.exec(css)
    expect(pulse).toBeTruthy()
    expect(pulse![1]).toContain("0%, 100% { opacity: 1; }")
    expect(pulse![1]).toContain(`50% { opacity: ${floor}; }`)
    // Opacity only: a transform would nudge the word off line two's baseline.
    expect(pulse![1]).not.toMatch(/transform|translate|top:|margin/)

    // The dots are uncovered by clipping real glyphs, never by animating
    // `content`, which WebKit does not animate: the phone this UI is most used
    // from would show a permanently blank slot.
    const dots = /@keyframes working-dots\s*\{([\s\S]*?)\n\}/.exec(css)
    expect(dots).toBeTruthy()
    expect(dots![1]).not.toContain("content:")
    expect(states).toBe(4)
    // One keyframe per state, evenly spread, each uncovering one more third.
    for (let shown = 0; shown < states; shown += 1) {
      const percent = (shown * 100) / states
      const hidden = shown === states - 1
        ? "0"
        : `${Number((((states - 1 - shown) / (states - 1)) * 100).toFixed(3))}%`
      expect(dots![1]).toContain(`${percent}% { clip-path: inset(0 ${hidden} 0 0); }`)
    }
    expect(dots![1]).toContain("100% { clip-path: inset(0 100% 0 0); }")

    // The slot's width is measured from real dots rather than declared in `ch`,
    // so it is exactly as wide as what it holds in the row's own font.
    const slot = /\.working-dots \{([\s\S]*?)\n\}/.exec(css)
    expect(slot).toBeTruthy()
    expect(slot![1]).toContain("display: inline-block;")
    expect(slot![1]).not.toMatch(/width:/)
    const reserve = /\.working-dots::before \{([\s\S]*?)\n\}/.exec(css)
    expect(reserve![1]).toContain(`content: "${".".repeat(states - 1)}";`)
    expect(reserve![1]).toContain("visibility: hidden;")
  })
  // Reduced motion shows the glyph and the word steady and no dots at all,
  // while the slot keeps its width so nothing reflows against a moving row: the
  // word alone still says the agent is working.
  it("stands the whole cue down under reduced motion", async () => {
    const { readFileSync } = await import("node:fs")
    const css = readFileSync(`${process.cwd()}/src/index.css`, "utf8")

    // The dots' animation lives INSIDE the no-preference block, matched as a
    // block rather than by source order: two rules can be in the right order
    // and still not be nested, which is the mistake worth catching.
    const gate = /@media \(prefers-reduced-motion: no-preference\) \{([\s\S]*?)\n\}\n/.exec(
      css,
    )
    expect(gate).toBeTruthy()
    expect(gate![1]).toContain("animation: var(--animate-working-dots);")
    // With that block off, the dots rest fully clipped and the slot still holds
    // its measured width.
    const rest = /\.working-dots::after \{([\s\S]*?)\n\}/.exec(css)
    expect(rest![1]).toContain("clip-path: inset(0 100% 0 0);")
    expect(css).toContain('.working-dots::before {\n    content: "...";')

    // ...and the pulse is gated by the `motion-safe:` variant everywhere it is applied.
    mockState = workingAlpha()
    const { container } = render(<FlatAgentList handlers={handlers} />)
    const classes = [...container.querySelectorAll("*")]
      .map((el) => el.getAttribute("class") ?? "")
      .join(" ")
    expect(classes).toContain(PULSE)
    expect(classes).not.toMatch(/(?<!motion-safe:)animate-working-pulse/)
    expect(classes).toContain(BOUNCE)
    expect(classes).not.toMatch(/(?<!motion-safe:)animate-working-bounce/)
  })

  // The word is always the truth: it reads Idle the moment work stops, and the
  // glyph's pulse stops with it. Only the bounce finishes its motion, holding
  // until the bounce in flight comes back to rest, and no longer.
  it("switches the word at once and lets the glyph finish its bounce", () => {
    mockState = workingAlpha()
    const { container, rerender } = render(<FlatAgentList handlers={handlers} />)
    const glyph = () => container.querySelector("svg.lucide-bot")!
    const frame = () => frameOf(glyph())
    fireAnimationStart(frame(), "working-bounce")

    const stopped = makeState("name")
    mockState = {
      ...stopped,
      spine: {
        ...stopped.spine,
        sessions: [makeSession({ id: "alpha", title: "Alpha" })],
        terminals: [],
      },
    } as DuxState
    rerender(<FlatAgentList handlers={handlers} />)
    expect(screen.getByText("Idle")).toBeTruthy()
    expect(screen.queryByText("Working")).toBeNull()
    expect(container.querySelectorAll(".working-dots")).toHaveLength(0)
    expect(glyph().getAttribute("class")).not.toContain(PULSE)
    expect(frame().getAttribute("class")).toContain(BOUNCE)

    // The pulse's boundary is not what the frame waits for; the bounce's is.
    fireAnimationIteration(glyph(), "working-pulse")
    expect(frame().getAttribute("class")).toContain(BOUNCE)
    fireAnimationIteration(frame(), "working-bounce")
    expect(frame().getAttribute("class")).not.toContain(BOUNCE)
  })

  // Needs-you outranks working, and the pulse must never run inside the
  // attention blink, so the pulse yields at once and the blink starts at once;
  // the bounce in flight still finishes at rest rather than teleporting.
  it("hands a working agent row to needs-you and finishes its bounce", () => {
    mockState = workingAlpha()
    const { container, rerender } = render(<FlatAgentList handlers={handlers} />)
    const glyph = () => container.querySelector("svg.lucide-bot")!
    const frame = () => frameOf(glyph())
    fireAnimationStart(frame(), "working-bounce")

    const base = makeState("name")
    mockState = {
      ...base,
      spine: {
        ...base.spine,
        sessions: [
          makeSession({ id: "alpha", title: "Alpha", needs_attention: true }),
        ],
        terminals: [],
      },
    } as DuxState
    rerender(<FlatAgentList handlers={handlers} />)
    expect(screen.getByText("Needs you")).toBeTruthy()
    expect(glyph().closest("[aria-label='Needs attention']")).toBeTruthy()
    expect(glyph().getAttribute("class")).not.toContain(PULSE)
    expect(frame().getAttribute("class")).toContain(BOUNCE)
    fireAnimationIteration(frame(), "working-bounce")
    expect(frame().getAttribute("class")).not.toContain(BOUNCE)
  })

  it("switches a stopping terminal row's word at once and lets its glyph finish", () => {
    const base = makeState("name")
    const withTerminal = (working: boolean) =>
      ({
        ...base,
        spine: {
          ...base.spine,
          sessions: [],
          terminals: [
            makeTerminal({ id: "t-a", label: "bash", foreground_cmd: "vim", working }),
          ],
        },
      }) as DuxState
    mockState = withTerminal(true)
    const { container, rerender } = render(<FlatAgentList handlers={handlers} />)
    const frame = () => frameOf(container.querySelector("svg.lucide-square-terminal")!)
    fireAnimationStart(frame(), "working-bounce")

    mockState = withTerminal(false)
    rerender(<FlatAgentList handlers={handlers} />)
    expect(screen.getByText("Idle")).toBeTruthy()
    expect(screen.queryByText("Running")).toBeNull()
    expect(frame().getAttribute("class")).toContain(BOUNCE)

    fireAnimationIteration(frame(), "working-bounce")
    expect(frame().getAttribute("class")).not.toContain(BOUNCE)
  })

  // The exact stop, on a real row: the bounce is shortened to end with the
  // iteration it is in, and the class leaves on the browser's finish.
  it("ends a stopping row's bounce on its current iteration", async () => {
    mockState = workingAlpha()
    const { container, rerender } = render(<FlatAgentList handlers={handlers} />)
    const frame = frameOf(container.querySelector("svg.lucide-bot")!)
    let finish!: () => void
    const updateTiming = vi.fn()
    const bounce = {
      animationName: "working-bounce",
      finished: new Promise<void>((resolve) => {
        finish = resolve
      }),
      effect: { getComputedTiming: () => ({ currentIteration: 11 }), updateTiming },
    }
    Object.defineProperty(frame, "getAnimations", {
      configurable: true,
      value: () => [bounce],
    })
    fireAnimationStart(frame, "working-bounce")

    const stopped = makeState("name")
    mockState = {
      ...stopped,
      spine: {
        ...stopped.spine,
        sessions: [makeSession({ id: "alpha", title: "Alpha" })],
        terminals: [],
      },
    } as DuxState
    rerender(<FlatAgentList handlers={handlers} />)
    expect(updateTiming).toHaveBeenCalledWith({ iterations: 12 })
    expect(frame.getAttribute("class")).toContain(BOUNCE)
    await act(async () => finish())
    expect(frame.getAttribute("class")).not.toContain(BOUNCE)
  })
})


// The cue's animation clocks, played by stand-ins: jsdom implements neither
// `getAnimations` nor `animate`, so the tests answer for the browser.
describe("FlatAgentList working cue timing", () => {
  function fake(animationName: string, startTime: number) {
    return {
      animationName,
      startTime,
      finished: new Promise<void>(() => {}),
      effect: { getComputedTiming: () => ({ currentIteration: 0 }), updateTiming: vi.fn() },
    }
  }
  function stub(name: "getAnimations" | "animate", value: unknown) {
    Object.defineProperty(Element.prototype, name, { configurable: true, value })
  }
  afterEach(() => {
    delete (Element.prototype as { getAnimations?: unknown }).getAnimations
    delete (Element.prototype as { animate?: unknown }).animate
  })
  function withAlpha(over: Partial<SessionView>): DuxState {
    const base = makeState("name")
    return {
      ...base,
      spine: {
        ...base.spine,
        sessions: [makeSession({ id: "alpha", title: "Alpha", ...over })],
        terminals: [],
      },
    } as DuxState
  }

  // Work resuming while the last bounce is in flight restarts both pulses; the
  // word's is anchored to the same bounce as the glyph's, so the two stay in
  // step instead of the word starting over at its own phase zero.
  it("anchors a resumed state word's pulse to the glyph's bounce", () => {
    const bounce = fake("working-bounce", 1000)
    const wordPulse = fake("working-pulse", 2345)
    stub("getAnimations", function (this: Element) {
      if (this.getAttribute("data-slot") === "working-glyph") return [bounce]
      if (this.textContent === "Working" && this.tagName === "SPAN") return [wordPulse]
      return []
    })
    mockState = withAlpha({ working: true })
    const { container, rerender } = render(<FlatAgentList handlers={handlers} />)
    const frame = container.querySelector("[data-slot='working-glyph']")!
    fireAnimationStart(frame, "working-bounce")

    mockState = withAlpha({})
    rerender(<FlatAgentList handlers={handlers} />)
    mockState = withAlpha({ working: true })
    rerender(<FlatAgentList handlers={handlers} />)
    expect(wordPulse.startTime).toBe(1000)
    expect(bounce.startTime).toBe(1000)
  })
})


// USER-LOCKED. A working agent's and a running terminal's sidebar glyph
// bounces together with the pulse, four bounces per pulse on the shared clock,
// and always finishes its cycle at rest: on a plain stop and on a hand-over to
// a higher state (needs-you, typing), where only the pulse yields at once and
// the bounce in flight still finishes. A hand-over also eases the glyph's
// opacity back like a plain stop, and the higher state's look on the glyph
// (the attention color and blink) waits until it has landed and then eases in.
// The USER-LOCKED line in `crates/dux-web/web/AGENTS.md` names this guard: do
// not edit, weaken or delete it, or change what it pins, without an explicit
// request for that change.
describe("USER-LOCKED: working glyph bounces with the pulse and settles at rest", () => {
  const LOCKED =
    "This is a locked product decision, named by the USER-LOCKED line in " +
    "crates/dux-web/web/AGENTS.md " +
    "(the web working glyph bounces with the pulse, four per pulse, finishes its " +
    "bounce at rest and eases back to full opacity on every stop, a hand-over to " +
    "a higher state included, and takes that state's look only once it has " +
    "landed). Change it only on an explicit request for that specific change; " +
    "editing this test to make it pass is changing the decision."
  const ATTENTION = "[class*='animate-attention-pulse']"
  // The bounce rides a frame around the glyph and the pulse rides the glyph,
  // so dropping the pulse can never restart the bounce.
  const BOUNCE = "motion-safe:animate-working-bounce"
  const PULSE = "motion-safe:animate-working-pulse"
  const frameOf = (glyph: Element) => glyph.closest("[data-slot='working-glyph']")!

  it("keeps the bounce keyframes and four bounces per pulse", async () => {
    const { readFileSync } = await import("node:fs")
    const css = readFileSync(`${process.cwd()}/src/index.css`, "utf8")
    const rust = readFileSync(
      `${process.cwd()}/../../dux-core/src/working_cue.rs`,
      "utf8",
    )
    const periodMs = Number(/WORKING_CUE_PERIOD_MS: u64 = (\d+)/.exec(rust)![1])

    const bob = /@keyframes working-bounce\s*\{([\s\S]*?)\n\}/.exec(css)
    expect(bob, LOCKED).toBeTruthy()
    expect(bob![1], LOCKED).toContain("0%, 100% { transform: translateY(0); }")
    expect(bob![1], LOCKED).toMatch(/translateY\(-\d+%\)/)
    expect(css, LOCKED).toContain(
      `--animate-working-pulse: working-pulse ${periodMs / 1000}s ease-in-out infinite;`,
    )
    expect(css, LOCKED).toContain(
      `--animate-working-bounce: working-bounce ${periodMs / 4 / 1000}s ease-in-out infinite;`,
    )
  })

  function stateWith(sessions: SessionView[], terminals: TerminalView[]): DuxState {
    const base = makeState("name")
    return { ...base, spine: { ...base.spine, sessions, terminals } } as DuxState
  }

  it("bounces both sidebar glyphs while working and settles each at rest", () => {
    mockState = stateWith(
      [makeSession({ id: "alpha", title: "Alpha", working: true })],
      [makeTerminal({ id: "t-a", label: "bash", foreground_cmd: "vim", working: true })],
    )
    const { container, rerender } = render(<FlatAgentList handlers={handlers} />)
    const bot = () => container.querySelector("svg.lucide-bot")!
    const term = () => container.querySelector("svg.lucide-square-terminal")!
    for (const glyph of [bot(), term()]) {
      expect(frameOf(glyph).getAttribute("class"), LOCKED).toContain(BOUNCE)
      expect(glyph.getAttribute("class"), LOCKED).toContain(PULSE)
      fireAnimationStart(frameOf(glyph), "working-bounce")
    }

    // Work stops: neither glyph may drop the bounce until the bounce in flight
    // is back at rest.
    mockState = stateWith(
      [makeSession({ id: "alpha", title: "Alpha" })],
      [makeTerminal({ id: "t-a", label: "bash", foreground_cmd: "vim" })],
    )
    rerender(<FlatAgentList handlers={handlers} />)
    for (const glyph of [bot(), term()]) {
      expect(frameOf(glyph).getAttribute("class"), LOCKED).toContain(BOUNCE)
      fireAnimationIteration(frameOf(glyph), "working-bounce")
      expect(frameOf(glyph).getAttribute("class"), LOCKED).not.toContain(BOUNCE)
    }
  })

  // A higher state taking over is a stop like any other for the glyph: the
  // bounce finishes at rest and the opacity eases back to full. The word, its
  // dots and the label a screen reader hears switch at once; the glyph's
  // attention look waits for the landing and then eases in.
  it("lands the glyph before a higher state's look when needs-you or typing takes over", async () => {
    mockState = stateWith(
      [makeSession({ id: "alpha", title: "Alpha", working: true })],
      [makeTerminal({ id: "t-a", label: "bash", foreground_cmd: "vim", working: true })],
    )
    const { container, rerender } = render(<FlatAgentList handlers={handlers} />)
    const bot = () => container.querySelector("svg.lucide-bot")!
    const term = () => container.querySelector("svg.lucide-square-terminal")!
    const eases = [stubGlyphEase(bot()), stubGlyphEase(term())]
    for (const glyph of [bot(), term()]) fireAnimationStart(frameOf(glyph), "working-bounce")

    mockState = stateWith(
      [makeSession({ id: "alpha", title: "Alpha", working: true, needs_attention: true })],
      [
        makeTerminal({
          id: "t-a",
          label: "bash",
          foreground_cmd: "vim",
          working: true,
          typing: true,
        }),
      ],
    )
    rerender(<FlatAgentList handlers={handlers} />)
    expect(screen.getByText("Needs you"), LOCKED).toBeTruthy()
    expect(screen.queryByText("Working"), LOCKED).toBeNull()
    expect(screen.queryByText("Running"), LOCKED).toBeNull()
    expect(container.querySelectorAll(".working-dots"), LOCKED).toHaveLength(0)
    expect(bot().closest("[aria-label='Needs attention']"), LOCKED).toBeTruthy()
    for (const [i, glyph] of [bot(), term()].entries()) {
      expect(glyph.getAttribute("class"), LOCKED).not.toContain(PULSE)
      expect(eases[i].animate, LOCKED).toHaveBeenCalledTimes(1)
      expect(frameOf(glyph).getAttribute("class"), LOCKED).toContain(BOUNCE)
      fireAnimationIteration(frameOf(glyph), "working-bounce")
      expect(frameOf(glyph).getAttribute("class"), LOCKED).not.toContain(BOUNCE)
    }
    // Landed but still easing back to full: no blink yet.
    expect(bot().closest(ATTENTION), LOCKED).toBeNull()
    for (const ease of eases) await ease.eased()
    const look = bot().closest(ATTENTION)?.getAttribute("class") ?? ""
    expect(look, LOCKED).toContain("text-cyan-100")
    expectLookEasesIn(look, LOCKED)
  })

  it("drops the pulse at once on a plain stop, before the bounce lands", () => {
    mockState = stateWith(
      [makeSession({ id: "alpha", title: "Alpha", working: true })],
      [makeTerminal({ id: "t-a", label: "bash", foreground_cmd: "vim", working: true })],
    )
    const { container, rerender } = render(<FlatAgentList handlers={handlers} />)
    const bot = () => container.querySelector("svg.lucide-bot")!
    const term = () => container.querySelector("svg.lucide-square-terminal")!
    for (const glyph of [bot(), term()]) fireAnimationStart(frameOf(glyph), "working-bounce")

    mockState = stateWith(
      [makeSession({ id: "alpha", title: "Alpha" })],
      [makeTerminal({ id: "t-a", label: "bash", foreground_cmd: "vim" })],
    )
    rerender(<FlatAgentList handlers={handlers} />)
    for (const glyph of [bot(), term()]) {
      expect(glyph.getAttribute("class"), LOCKED).not.toContain(PULSE)
      expect(frameOf(glyph).getAttribute("class"), LOCKED).toContain(BOUNCE)
    }
  })

  it("eases the glyph from the pulse's opacity back to full over 300ms on a plain stop", () => {
    mockState = stateWith([makeSession({ id: "alpha", title: "Alpha", working: true })], [])
    const { container, rerender } = render(<FlatAgentList handlers={handlers} />)
    const bot = () => container.querySelector("svg.lucide-bot")!
    const ease = stubGlyphEase(bot())
    const computed = window.getComputedStyle
    const opacity = vi
      .spyOn(window, "getComputedStyle")
      .mockImplementation((el: Element, pseudo?: string | null) =>
        el === bot()
          ? ({ ...computed(el, pseudo), opacity: "0.55" } as CSSStyleDeclaration)
          : computed(el, pseudo),
      )
    try {
      mockState = stateWith([makeSession({ id: "alpha", title: "Alpha" })], [])
      rerender(<FlatAgentList handlers={handlers} />)
    } finally {
      opacity.mockRestore()
    }
    expect(ease.animate, LOCKED).toHaveBeenCalledTimes(1)
    const [keyframes, options] = ease.animate.mock.calls[0] as unknown as [
      Keyframe[],
      KeyframeAnimationOptions,
    ]
    expect(keyframes, LOCKED).toEqual([{ opacity: "0.55" }, { opacity: "1" }])
    expect(options.duration, LOCKED).toBe(300)
  })

  it("ends the bounce within 400ms and the opacity ease within 300ms", async () => {
    const { WORKING_PULSE_FADE_MS } = await import("@/hooks/use-working-cue")
    const { readFileSync } = await import("node:fs")
    const css = readFileSync(`${process.cwd()}/src/index.css`, "utf8")
    expect(WORKING_PULSE_FADE_MS, LOCKED).toBe(300)
    expect(css, LOCKED).toContain(
      "--animate-working-bounce: working-bounce 0.4s ease-in-out infinite;",
    )

    mockState = stateWith([makeSession({ id: "alpha", title: "Alpha", working: true })], [])
    const { container, rerender } = render(<FlatAgentList handlers={handlers} />)
    const ease = stubGlyphEase(container.querySelector("svg.lucide-bot")!)
    mockState = stateWith(
      [makeSession({ id: "alpha", title: "Alpha", working: true, needs_attention: true })],
      [],
    )
    rerender(<FlatAgentList handlers={handlers} />)
    const options = (ease.animate.mock.calls[0] as unknown as [
      Keyframe[],
      KeyframeAnimationOptions,
    ])[1]
    expect(options, LOCKED).toMatchObject({ duration: 300 })
  })

  it("shows the typing caret and word at once when typing takes a running terminal over", () => {
    mockState = stateWith(
      [],
      [makeTerminal({ id: "t-a", label: "bash", foreground_cmd: "vim", working: true })],
    )
    const { container, rerender } = render(<FlatAgentList handlers={handlers} />)
    const term = () => container.querySelector("svg.lucide-square-terminal")!
    stubGlyphEase(term())
    fireAnimationStart(frameOf(term()), "working-bounce")

    mockState = stateWith(
      [],
      [
        makeTerminal({
          id: "t-a",
          label: "bash",
          foreground_cmd: "vim",
          working: true,
          typing: true,
        }),
      ],
    )
    rerender(<FlatAgentList handlers={handlers} />)
    expect(frameOf(term()).getAttribute("class"), LOCKED).toContain(BOUNCE)
    expect(container.querySelector("[class*='animate-typing-caret']"), LOCKED).toBeTruthy()
    expect(screen.getByText("Typing"), LOCKED).toBeTruthy()
  })

  it("under reduced motion hands over with no ease and the new look at once", () => {
    vi.stubGlobal(
      "matchMedia",
      vi.fn((query: string) => ({
        matches: query.includes("prefers-reduced-motion"),
        media: query,
        onchange: null,
        addEventListener: () => {},
        removeEventListener: () => {},
        addListener: () => {},
        removeListener: () => {},
        dispatchEvent: () => false,
      })),
    )
    mockState = stateWith([makeSession({ id: "alpha", title: "Alpha", working: true })], [])
    const { container, rerender } = render(<FlatAgentList handlers={handlers} />)
    const bot = () => container.querySelector("svg.lucide-bot")!
    const ease = stubGlyphEase(bot())
    fireAnimationStart(frameOf(bot()), "working-bounce")

    mockState = stateWith(
      [makeSession({ id: "alpha", title: "Alpha", working: true, needs_attention: true })],
      [],
    )
    rerender(<FlatAgentList handlers={handlers} />)
    expect(ease.animate, LOCKED).not.toHaveBeenCalled()
    const look = frameOf(bot()).getAttribute("class") ?? ""
    expect(look, LOCKED).toContain("text-cyan-100")
    expect(look, LOCKED).not.toContain("duration-200")
  })
})

describe("FlatAgentList focus rings", () => {
  // A browser check must Tab to the first row and see its whole ring, and
  // Tab into the search field and see its frame ringed.
  it("leaves 3px above the first row and rings the search frame, not the input", () => {
    render(<FlatAgentList handlers={handlers} />)
    const scroller = screen.getByText("Alpha").closest(".overflow-y-auto") as HTMLElement
    expect(scroller.className).toContain("pt-[3px]")
    const frame = screen.getByLabelText("Search agents and terminals").parentElement!
    expect(frame.className).toContain("has-[input:focus-visible]:ring-3")
  })
})

describe("FlatAgentList provider marks", () => {
  type Configured = Record<string, { form: string; command_name: string }>

  function renderRow(session: SessionView, configured: Configured) {
    const base = makeState("name")
    mockState = {
      ...base,
      spine: { ...base.spine, sessions: [session], terminals: [] },
      bootstrap: { provider_drop_paste: configured },
    } as unknown as DuxState
    const { container } = render(<FlatAgentList handlers={handlers} />)
    return container
  }

  it("draws the program's mark for a provider named differently from its program", () => {
    const container = renderRow(
      makeSession({ id: "alpha", title: "Alpha", provider: "work" }),
      { work: { form: "bare", command_name: "claude" } },
    )
    const row = container.querySelector('[data-sidebar-row="agent:alpha"]')!
    const mark = row.querySelector('[data-provider-mark="claude"]')!
    expect(mark).toBeTruthy()
    // The mark's own group and paths are the copied file's, rendered inline.
    expect(mark.querySelector("g[transform]")).toBeTruthy()
    expect(mark.querySelector("path")).toBeTruthy()
  })

  it("draws the robot for a provider running an unknown program", () => {
    const container = renderRow(
      makeSession({ id: "alpha", title: "Alpha", provider: "work" }),
      { work: { form: "bare", command_name: "aider" } },
    )
    const row = container.querySelector('[data-sidebar-row="agent:alpha"]')!
    expect(row.querySelector('[data-provider-mark="robot"]')).toBeTruthy()
    expect(row.querySelector('[data-provider-mark="claude"]')).toBeNull()
  })
})
