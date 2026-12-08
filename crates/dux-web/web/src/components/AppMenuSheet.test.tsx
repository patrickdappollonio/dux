// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react"

import { installBrowserHistory } from "@/test/browserHistory"

const openCustomizeWebapp = vi.fn()
const sortAgents = vi.fn()
const openNewAgentPicker = vi.fn()
const openAddProjectForInit = vi.fn()
const openCloneProject = vi.fn()
const createStandaloneTerminal = vi.fn()
let ghAvailable = true
let mockSpine: unknown = {}
let mockWorkspaceError: unknown = null
vi.mock("@/lib/store", async (importOriginal) => ({
  // The real store underneath, because the browser's Back reaches the sheet
  // through it.
  ...(await importOriginal<typeof import("@/lib/store")>()),
  openCustomizeWebapp: () => openCustomizeWebapp(),
  openConfigEditor: vi.fn(),
  openMacrosDialog: vi.fn(),
  openProvidersDialog: vi.fn(),
  openGlobalEnv: vi.fn(),
  openTaskManager: vi.fn(),
  openWelcomeScreen: vi.fn(),
  openReleaseNotes: vi.fn(),
  sortAgents: (by: string) => sortAgents(by),
  openAddProject: vi.fn(),
  openAddProjectForInit: () => openAddProjectForInit(),
  openCloneProject: () => openCloneProject(),
  openCreateAgentFromPr: vi.fn(),
  openNewAgentPicker: (intent: string) => openNewAgentPicker(intent),
  createStandaloneTerminal: () => createStandaloneTerminal(),
  useDux: () => ({
    bootstrap: { gh_available: ghAvailable, github_integration: true },
    spine: mockSpine,
    workspaceError: mockWorkspaceError,
  }),
}))
let authPhase: import("@/lib/authGate").AuthPhase = { kind: "open", status: null }
vi.mock("@/lib/authGate", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/authGate")>()
  return { ...actual, useAuthPhase: () => authPhase }
})
vi.mock("@/lib/configApi", () => ({
  configApi: { reload: () => Promise.resolve() },
}))

// A history the store gives the sheet an entry in, installed before the store
// loads, so Back reaches the sheet the way the browser delivers it.
const browser = installBrowserHistory()
vi.stubGlobal(
  "fetch",
  vi.fn(() => Promise.reject(new Error("offline test"))),
)
const { AppMenuSheet } = await import("@/components/AppMenuSheet")
const { appMenuModel, findSubmenu } = await import("@/lib/appMenu")

const settle = () => new Promise((r) => setTimeout(r, 40))

afterEach(() => cleanup())

function Harness({ onOpenChange = vi.fn() }: { onOpenChange?: () => void }) {
  return <AppMenuSheet open onOpenChange={onOpenChange} />
}

describe("AppMenuSheet", () => {
  beforeEach(() => {
    vi.clearAllMocks()
    ghAvailable = true
    mockSpine = {}
    mockWorkspaceError = null
  })

  it("hides creation submenus while the workspace has never been read, keeping other entries", () => {
    mockSpine = null
    mockWorkspaceError = "dux's engine could not be reached."
    render(<Harness />)
    const rendered = screen.getAllByRole("menuitem").map((e) => e.textContent)
    expect(rendered).not.toContain("New")
    expect(rendered).not.toContain("Add project")
    expect(rendered).toContain("Projects…")
    expect(rendered).toContain("Preferences…")
    expect(rendered).toContain("What's new…")
  })

  // THE ANTI-DRIFT TEST. Both presentations render from one model, so the mobile
  // sheet's root list must match the desktop menu's top level exactly.
  it("renders the same top-level titles as the desktop menu", () => {
    render(<Harness />)
    const expected = appMenuModel({ ghAvailable: true, githubIntegrationEnabled: true, canSignOut: false, layout: { shown: "computer", choice: null } })
      .filter((e) => e.kind !== "separator")
      .map((e) => (e.kind === "separator" ? "" : e.title))
    const rendered = screen.getAllByRole("menuitem").map((e) => e.textContent)
    expect(rendered).toHaveLength(expected.length)
    for (const title of expected) {
      expect(rendered.some((t) => t?.includes(title))).toBe(true)
    }
  })

  // The mobile twin of AppMenu.test.tsx's first-load entry check: a flyout
  // cannot work on touch, so the two renderers are separate code and both must
  // be proven to carry the entries.
  it("offers both first-load screens at the root", () => {
    render(<Harness />)
    const rendered = screen.getAllByRole("menuitem").map((e) => e.textContent)
    expect(rendered.some((t) => t?.includes("Welcome screen"))).toBe(true)
    expect(rendered.some((t) => t?.includes("What's new"))).toBe(true)
  })

  it("offers the computer layout on a phone, and the way back once chosen", () => {
    const wide = window.innerWidth
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 390 })
    try {
      render(<Harness />)
      const titles = () => screen.getAllByRole("menuitem").map((e) => e.textContent)
      expect(titles()).toContain("Use the computer layout")
      expect(titles()).not.toContain("Choose the layout automatically")
      act(() => fireEvent.click(screen.getByRole("menuitem", { name: "Use the computer layout" })))
      expect(localStorage.getItem("dux:layout")).toBe("computer")
    } finally {
      localStorage.removeItem("dux:layout")
      Object.defineProperty(window, "innerWidth", { configurable: true, value: wide })
    }
  })

  it("offers the phone layout and the way back while the computer layout is chosen", () => {
    localStorage.setItem("dux:layout", "computer")
    try {
      render(<Harness />)
      const titles = screen.getAllByRole("menuitem").map((e) => e.textContent)
      expect(titles).toContain("Use the phone layout")
      expect(titles).toContain("Choose the layout automatically")
    } finally {
      localStorage.removeItem("dux:layout")
    }
  })

  it("shows the root title and no back arrow at the root", () => {
    render(<Harness />)
    expect(screen.getByText("Menu")).toBeTruthy()
    expect(screen.queryByLabelText("Back")).toBeNull()
  })

  it("drills down into Configuration and shows a back arrow", async () => {
    render(<Harness />)
    fireEvent.click(screen.getByText("Configuration"))
    await settle()
    expect(screen.getByLabelText("Back")).toBeTruthy()
    expect(screen.getByText("Edit config file…")).toBeTruthy()
    // The root's entries are gone: this is a drill-down, not an expansion.
    expect(screen.queryByText("Preferences…")).toBeNull()
  })

  it("shows the submenu title as the drilled-down header", async () => {
    render(<Harness />)
    fireEvent.click(screen.getByText("Sort agents by"))
    await settle()
    const sub = findSubmenu(appMenuModel({ ghAvailable: true, githubIntegrationEnabled: true, canSignOut: false, layout: { shown: "computer", choice: null } }), "sort-agents")!
    expect(screen.getAllByText(sub.title).length).toBeGreaterThan(0)
    expect(screen.getByText("Recently updated")).toBeTruthy()
  })

  it("returns to the root list from the back arrow", async () => {
    render(<Harness />)
    fireEvent.click(screen.getByText("Configuration"))
    await settle()
    fireEvent.click(screen.getByLabelText("Back"))
    await settle()
    expect(screen.getByText("Preferences…")).toBeTruthy()
    expect(screen.queryByLabelText("Back")).toBeNull()
  })

  it("resets to the root when reopened", async () => {
    const { rerender } = render(<AppMenuSheet open onOpenChange={vi.fn()} />)
    fireEvent.click(screen.getByText("Configuration"))
    await settle()
    expect(screen.getByLabelText("Back")).toBeTruthy()

    rerender(<AppMenuSheet open={false} onOpenChange={vi.fn()} />)
    await settle()
    rerender(<AppMenuSheet open onOpenChange={vi.fn()} />)
    await settle()
    expect(screen.getByText("Preferences…")).toBeTruthy()
    expect(screen.queryByLabelText("Back")).toBeNull()
  })

  it("gives every row at least a 44px touch target", () => {
    render(<Harness />)
    for (const row of screen.getAllByRole("menuitem")) {
      expect(row.className, row.textContent ?? "").toContain("min-h-11")
    }
  })

  it("closes on the browser's Back without running anything", async () => {
    const onOpenChange = vi.fn()
    const before = browser.index
    render(<AppMenuSheet open onOpenChange={onOpenChange} />)
    await waitFor(() => {
      expect(browser.index).toBe(before + 1)
    })
    act(() => browser.back())
    expect(onOpenChange).toHaveBeenCalledOnce()
    expect(onOpenChange.mock.calls[0][0]).toBe(false)
    expect(openCustomizeWebapp).not.toHaveBeenCalled()
  })

  it("runs the item action and closes the sheet", () => {
    const onOpenChange = vi.fn()
    render(<AppMenuSheet open onOpenChange={onOpenChange} />)
    fireEvent.click(screen.getByText("Preferences…"))
    expect(openCustomizeWebapp).toHaveBeenCalledOnce()
    expect(onOpenChange).toHaveBeenCalledWith(false)
  })

  // The mobile twin of AppMenu.test.tsx's creation-submenu checks: the sheet
  // drills into the same shared lists the launcher's New dialog reads.
  it("drills into New and routes a variant to its store action", async () => {
    const onOpenChange = vi.fn()
    render(<AppMenuSheet open onOpenChange={onOpenChange} />)
    fireEvent.click(screen.getByText("New"))
    await settle()
    expect(screen.getByLabelText("Back")).toBeTruthy()
    expect(screen.getByText("New agent from PR…")).toBeTruthy()
    fireEvent.click(screen.getByText("New agent from existing worktree…"))
    expect(openNewAgentPicker).toHaveBeenCalledWith("from_worktree")
    expect(onOpenChange).toHaveBeenCalledWith(false)
  })

  // The standalone terminal has no top-level row any more, so the drilled New
  // list is the sheet's only route to it.
  it("opens a standalone terminal from the drilled New list", async () => {
    const onOpenChange = vi.fn()
    render(<AppMenuSheet open onOpenChange={onOpenChange} />)
    expect(screen.queryByText("New standalone terminal in your home folder")).toBeNull()
    fireEvent.click(screen.getByText("New"))
    await settle()
    fireEvent.click(screen.getByText("New standalone terminal in your home folder"))
    expect(createStandaloneTerminal).toHaveBeenCalledOnce()
    expect(onOpenChange).toHaveBeenCalledWith(false)
  })

  // The terminal rows now carry their location, which makes them the longest
  // titles in the sheet. The row lets a title wrap instead of clipping it, so
  // the half that says WHERE the shell opens survives a 390px phone.
  it("lets a long creation title wrap rather than clipping it", async () => {
    render(<AppMenuSheet open onOpenChange={vi.fn()} />)
    fireEvent.click(screen.getByText("New"))
    await settle()
    const label = screen.getByText(
      "New standalone terminal in your home folder",
    )
    const row = label.closest('[role="menuitem"]')
    expect(row).toBeTruthy()
    for (
      let node: Element | null = label;
      node && node !== row?.parentElement;
      node = node.parentElement
    ) {
      expect(node.className).not.toMatch(
        /truncate|text-ellipsis|whitespace-nowrap|line-clamp/,
      )
    }
  })

  it("hides the from-PR variant when gh is unavailable", async () => {
    ghAvailable = false
    render(<Harness />)
    fireEvent.click(screen.getByText("New"))
    await settle()
    expect(screen.getByText("New agent…")).toBeTruthy()
    expect(screen.queryByText("New agent from PR…")).toBeNull()
  })

  it("drills into Add project and routes a variant to its store action", async () => {
    const onOpenChange = vi.fn()
    render(<AppMenuSheet open onOpenChange={onOpenChange} />)
    fireEvent.click(screen.getByText("Add project"))
    await settle()
    expect(screen.getByText("Add project…")).toBeTruthy()
    fireEvent.click(screen.getByText("Initialize a repository…"))
    expect(openAddProjectForInit).toHaveBeenCalledOnce()
    expect(onOpenChange).toHaveBeenCalledWith(false)
  })

  it("runs a drilled-down item and closes the sheet", async () => {
    const onOpenChange = vi.fn()
    render(<AppMenuSheet open onOpenChange={onOpenChange} />)
    fireEvent.click(screen.getByText("Sort agents by"))
    await settle()
    fireEvent.click(screen.getByText("Created"))
    expect(sortAgents).toHaveBeenCalledWith("created")
    expect(onOpenChange).toHaveBeenCalledWith(false)
  })

  // The sheet is a hand-rolled list inside a dialog, so unlike the desktop
  // flyout (where base-ui supplies it) we own the ARIA.
  it("supplies menu semantics by hand", async () => {
    render(<Harness />)
    expect(screen.getByRole("menu")).toBeTruthy()
    const submenuRow = screen.getByText("Configuration").closest("button")!
    expect(submenuRow.getAttribute("aria-haspopup")).toBe("menu")
    expect(submenuRow.getAttribute("aria-expanded")).toBe("false")
    const plainRow = screen.getByText("Preferences…").closest("button")!
    expect(plainRow.getAttribute("aria-haspopup")).toBeNull()
  })

  it("renders every row with an icon", () => {
    render(<Harness />)
    for (const row of screen.getAllByRole("menuitem")) {
      expect(row.querySelector("svg"), row.textContent ?? "").toBeTruthy()
    }
  })
})

describe("Sign out in this menu", () => {
  afterEach(() => {
    authPhase = { kind: "open", status: null }
  })

  it("is offered to a page signed in with a password", async () => {
    const { normalizeAuthStatus } = await import("@/lib/authApi")
    authPhase = {
      kind: "open",
      status: normalizeAuthStatus({ password_set: true, signed_in: true }),
    }
    render(<Harness />)
    await settle()
    expect(screen.getByRole("menuitem", { name: "Sign out" })).toBeTruthy()
  })

  it("is absent where there is no session to end", async () => {
    render(<Harness />)
    await settle()
    expect(screen.queryByRole("menuitem", { name: "Sign out" })).toBeNull()
  })
})
