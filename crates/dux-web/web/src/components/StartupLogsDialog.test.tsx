// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"

import type { DuxState } from "@/lib/store"
import { holdCloseAnimations } from "@/test/closeAnimation"
import { installBootStubsAndMatchMedia } from "@/test/bootStubs"

// The startup-command log viewer serves two SCOPES from one dialog: one agent's
// runs, and every run across every agent of a project. What the dialog must get
// right is that a user who opens both in sequence can tell them apart, so the
// title, the subtitle and the empty state are all asserted per scope here.

let mockState: DuxState
const closeStartupLogsSpy = vi.hoisted(() => vi.fn())
const refreshStartupLogsSpy = vi.hoisted(() => vi.fn())
const retryStartupLogsSpy = vi.hoisted(() => vi.fn())
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    closeStartupLogs: closeStartupLogsSpy,
    refreshStartupLogs: refreshStartupLogsSpy,
    retryStartupLogs: retryStartupLogsSpy,
  }
})

installBootStubsAndMatchMedia()
const { StartupLogsDialog } = await import("./StartupLogsDialog")
const { startupLogsCopy } = await import("./startupLogsCopy")
const { chip } = await import("@/lib/prose")

const SPINE = {
  projects: [{ id: "p1", name: "Repo" }],
  sessions: [
    {
      id: "s1",
      title: "Fix login",
      workspace: { kind: "managed", project_id: "p1", branch_name: "fix-login", initial_branch: "fix-login", branch_provenance: "created", source_branch: "main", worktree_path: "/wt/s1" },
    },
  ],
}

let rerender: (ui: React.ReactElement) => void = () => {}
const cleanupless = (ui: React.ReactElement) => rerender(ui)

function renderOpen(over: Partial<DuxState>) {
  mockState = {
    spine: SPINE,
    startupLogsTarget: null,
    startupLogsScope: "agent",
    startupLogsEntries: [],
    startupLogsSelected: null,
    startupLogsLoading: false,
    startupLogsError: null,
    ...over,
  } as unknown as DuxState
  ;({ rerender } = render(<StartupLogsDialog />))
}

const ONE_RUN = {
  startupLogsEntries: [{ name: "20260101T000000Z-fix-login.log", modified_at: null }],
  startupLogsSelected: {
    name: "20260101T000000Z-fix-login.log",
    content: "install ok",
  },
}

beforeEach(() => {
  installBootStubsAndMatchMedia()
  closeStartupLogsSpy.mockClear()
  refreshStartupLogsSpy.mockClear()
  retryStartupLogsSpy.mockClear()
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe("StartupLogsDialog", () => {
  it("names its one select by what it picks, with no label drawn", () => {
    renderOpen({ startupLogsTarget: "s1", startupLogsScope: "agent", ...ONE_RUN })
    expect(screen.getByRole("combobox", { name: "Log file" })).toBeTruthy()
  })

  it("names the AGENT in agent scope", () => {
    renderOpen({ startupLogsTarget: "s1", startupLogsScope: "agent", ...ONE_RUN })
    expect(screen.getByRole("heading").textContent).toBe(
      "Startup command logs: Fix login",
    )
    expect(screen.getByText("Fix login", { selector: "code" })).toBeTruthy()
    expect(screen.getByText(/in this agent's worktree/)).toBeTruthy()
    expect(screen.getByText("install ok")).toBeTruthy()
  })

  it("renders the log body in the bundled terminal font, not bare system mono", () => {
    renderOpen({ startupLogsTarget: "s1", startupLogsScope: "agent", ...ONE_RUN })
    const body = screen.getByText("install ok")
    expect(body.style.fontFamily).toContain("Dux Mono")
  })

  it("names the PROJECT and says it spans every agent in project scope", () => {
    renderOpen({ startupLogsTarget: "p1", startupLogsScope: "project", ...ONE_RUN })
    expect(screen.getByRole("heading").textContent).toBe(
      "Startup command logs: Repo (all agents)",
    )
    expect(screen.getByText("Repo", { selector: "code" })).toBeTruthy()
    expect(screen.getByText(/across every agent in this project/)).toBeTruthy()
    // The agent-scope subtitle must not leak into the project view.
    expect(screen.queryByText(/in this agent's worktree/)).toBeNull()
  })

  it("says a project has never run its startup command instead of showing a blank body", () => {
    renderOpen({ startupLogsTarget: "p1", startupLogsScope: "project" })
    expect(
      screen.getByText(/Run the startup command for an agent in this project/),
    ).toBeTruthy()
  })

  it("shows the error instead of the log list when the fetch failed", () => {
    renderOpen({
      startupLogsTarget: "s1",
      startupLogsScope: "agent",
      ...ONE_RUN,
      startupLogsError: "could not read the log directory",
    })
    const alert = screen.getByRole("alert")
    expect(alert.textContent).toBe("could not read the log directory")
    expect(alert.querySelector("svg")?.getAttribute("aria-hidden")).toBe("true")
    expect(alert.parentElement?.className.split(/\s+/)).toEqual([
      "flex",
      "h-64",
      "flex-col",
      "justify-center",
    ])
    expect(screen.queryByText("install ok")).toBeNull()
  })

  it("shows a spinner rather than the empty state while the first list is loading", () => {
    renderOpen({
      startupLogsTarget: "s1",
      startupLogsScope: "agent",
      startupLogsLoading: true,
    })
    expect(screen.queryByText(/Run the startup command for this agent/)).toBeNull()
  })

  it("keeps the log body on screen while switching to another run", () => {
    renderOpen({
      startupLogsTarget: "s1",
      startupLogsScope: "agent",
      ...ONE_RUN,
      startupLogsLoading: true,
    })
    expect(screen.getByText("install ok")).toBeTruthy()
  })

  it("closes itself when the project it is scoped to vanishes", () => {
    renderOpen({ startupLogsTarget: "gone", startupLogsScope: "project" })
    expect(closeStartupLogsSpy).toHaveBeenCalled()
  })

  it("does not close a project view just because no session matches its id", () => {
    // The vanished-target guard must consult PROJECTS in project scope; keying
    // it off the session list would slam the dialog shut immediately.
    renderOpen({ startupLogsTarget: "p1", startupLogsScope: "project", ...ONE_RUN })
    expect(closeStartupLogsSpy).not.toHaveBeenCalled()
  })

  it("shows a missing startup log with its name chip and offers Refresh list, not Retry", () => {
    renderOpen({
      startupLogsTarget: "s1",
      startupLogsScope: "agent",
      ...ONE_RUN,
      startupLogsError: [
        "There is no startup command log named ",
        chip("old.log"),
        ". Refresh the list to see what exists now.",
      ],
      startupLogsErrorKind: "missing",
    })
    const alert = screen.getByRole("alert")
    expect(alert.textContent).toBe(
      "There is no startup command log named old.log. Refresh the list to see what exists now.",
    )
    expect(alert.querySelector("code")?.textContent).toBe("old.log")
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull()
    fireEvent.click(screen.getByRole("button", { name: "Refresh list" }))
    expect(refreshStartupLogsSpy).toHaveBeenCalledTimes(1)
  })

  it("shows a passing failure with Retry, never an empty state", () => {
    renderOpen({
      startupLogsTarget: "s1",
      startupLogsScope: "agent",
      startupLogsError: "dux's engine could not be reached. Try again.",
      startupLogsErrorKind: "retryable",
    })
    expect(screen.getByRole("alert").textContent).toBe("dux's engine could not be reached. Try again.")
    expect(screen.queryByText(/Run the startup command/)).toBeNull()
    fireEvent.click(screen.getByRole("button", { name: "Retry" }))
    expect(retryStartupLogsSpy).toHaveBeenCalledTimes(1)
  })
})

describe("startupLogsCopy", () => {
  it("names the entity in the title and the breadth in the subtitle", () => {
    const project = startupLogsCopy("project", "Repo", undefined)
    expect(project.title).toEqual([
      "Startup command logs: ",
      chip("Repo"),
      " (all agents)",
    ])
    expect(project.description).toContain("across every agent in this project")
    expect(project.emptyMessage).toContain("for an agent in this project")

    const agent = startupLogsCopy("agent", undefined, "Fix login")
    expect(agent.title).toEqual(["Startup command logs: ", chip("Fix login")])
    expect(agent.description).toContain("in this agent's worktree")
    expect(agent.emptyMessage).toContain("for this agent")
  })

  it("falls back to the generic noun when the entity is not in the spine", () => {
    // A generic noun is prose, not a name, so it is no chip.
    expect(startupLogsCopy("project", undefined, undefined).title).toEqual([
      "Startup command logs: project (all agents)",
    ])
    expect(startupLogsCopy("agent", undefined, undefined).title).toEqual([
      "Startup command logs: agent",
    ])
  })

  it("ignores the other scope's name", () => {
    expect(startupLogsCopy("project", "Repo", "Fix login").title).toContainEqual(
      chip("Repo"),
    )
    expect(startupLogsCopy("agent", "Repo", "Fix login").title).toContainEqual(
      chip("Fix login"),
    )
  })
})

// The dialog animates out after it closes, and shows what it showed when the
// close began rather than what the store was reset to.
describe("StartupLogsDialog while it closes", () => {
  it("keeps its title and its log", () => {
    renderOpen({ startupLogsTarget: "s1", startupLogsScope: "agent", ...ONE_RUN })
    holdCloseAnimations()
    mockState = {
      ...mockState,
      startupLogsTarget: null,
      startupLogsEntries: [],
      startupLogsSelected: null,
    } as DuxState
    cleanupless(<StartupLogsDialog />)
    expect(screen.getByRole("heading", { hidden: true }).textContent).toBe("Startup command logs: Fix login")
    expect(screen.getByText("install ok")).toBeTruthy()
  })
})
