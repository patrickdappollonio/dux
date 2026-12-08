// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"

const openCustomizeWebapp = vi.fn()
const openCreateAgentFromPr = vi.fn()
const openNewAgentPicker = vi.fn()
const openAddProject = vi.fn()
const openCloneProject = vi.fn()
const createStandaloneTerminal = vi.fn()
let ghAvailable = true
let mockSpine: unknown = {}
let mockWorkspaceError: unknown = null
vi.mock("@/lib/store", () => ({
  openCustomizeWebapp: () => openCustomizeWebapp(),
  openConfigEditor: vi.fn(),
  openMacrosDialog: vi.fn(),
  openProvidersDialog: vi.fn(),
  openGlobalEnv: vi.fn(),
  openTaskManager: vi.fn(),
  openWelcomeScreen: vi.fn(),
  openReleaseNotes: vi.fn(),
  sortAgents: vi.fn(),
  openAddProject: () => openAddProject(),
  openAddProjectForInit: vi.fn(),
  openCloneProject: () => openCloneProject(),
  openCreateAgentFromPr: (projectId: string | null) =>
    openCreateAgentFromPr(projectId),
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

import { AppMenu } from "@/components/AppMenu"
import { appMenuModel, type AppMenuEntry } from "@/lib/appMenu"

function walk(entries: AppMenuEntry[]): AppMenuEntry[] {
  return entries.flatMap((e) =>
    e.kind === "submenu" ? [e, ...walk(e.entries)] : [e],
  )
}

const settle = () => new Promise((r) => setTimeout(r, 40))

afterEach(() => cleanup())

describe("AppMenu", () => {
  beforeEach(() => {
    vi.clearAllMocks()
    ghAvailable = true
    mockSpine = {}
    mockWorkspaceError = null
  })

  it("hides creation submenus while the workspace has never been read, keeping other entries", async () => {
    mockSpine = null
    mockWorkspaceError = "dux's engine could not be reached."
    render(<AppMenu />)
    fireEvent.click(screen.getByRole("button", { name: /^settings$/i }))
    await screen.findByRole("menu")
    const rendered = screen.getAllByRole("menuitem").map((e) => e.textContent)
    expect(rendered).not.toContain("New")
    expect(rendered).not.toContain("Add project")
    expect(rendered).toContain("Projects…")
    expect(rendered).toContain("Preferences…")
    expect(rendered).toContain("What's new…")
  })

  it("renders a cog trigger labelled Menu", () => {
    render(<AppMenu />)
    expect(screen.getByRole("button", { name: /^settings$/i })).toBeTruthy()
  })

  // The trigger is a real <button>, so a browser fires its click on Enter/Space
  // natively. jsdom does NOT synthesize that click, so asserting "Enter opens
  // it" here would test jsdom, not our menu. What IS ours to prove: the trigger
  // is tab-reachable, and base-ui's own keyboard affordance (ArrowDown) opens
  // the menu and moves focus into it.
  it("is reachable by keyboard", () => {
    render(<AppMenu />)
    const trigger = screen.getByRole("button", { name: /^settings$/i })
    trigger.focus()
    expect(document.activeElement).toBe(trigger)
    expect(trigger.tagName).toBe("BUTTON")
    expect(trigger.getAttribute("aria-haspopup")).toBe("menu")
  })

  it("opens on ArrowDown and moves focus into the menu", async () => {
    render(<AppMenu />)
    const trigger = screen.getByRole("button", { name: /^settings$/i })
    trigger.focus()
    fireEvent.keyDown(trigger, { key: "ArrowDown" })
    expect(await screen.findByRole("menu")).toBeTruthy()
    await settle()
    // The first entry is the New-agent SUBMENU trigger now that the creation
    // submenus open the menu, so keyboard focus lands on a sub-trigger.
    expect(document.activeElement?.getAttribute("data-slot")).toBe(
      "dropdown-menu-sub-trigger",
    )
  })

  // Base UI does NOT set aria-expanded=true on an OPEN menu trigger (it stays
  // "false" and the trigger gains data-popup-open instead), as confirmed
  // against base-ui 1.5.0. Assert what the primitive actually emits.
  it("marks the open trigger with data-popup-open, not aria-expanded", async () => {
    render(<AppMenu />)
    const trigger = screen.getByRole("button", { name: /^settings$/i })
    fireEvent.click(trigger)
    await screen.findByRole("menu")
    expect(trigger.hasAttribute("data-popup-open")).toBe(true)
    expect(trigger.getAttribute("aria-controls")).toBeTruthy()
  })

  it("renders one menuitem per model entry", async () => {
    render(<AppMenu />)
    fireEvent.click(screen.getByRole("button", { name: /^settings$/i }))
    await screen.findByRole("menu")

    // Drive the expectation from the model, never a hand-written list.
    const topLevel = appMenuModel({
      ghAvailable: true,
      githubIntegrationEnabled: true,
      canSignOut: false,
      layout: { shown: "computer", choice: null },
    }).filter((e) => e.kind !== "separator")
    const rendered = screen.getAllByRole("menuitem").map((e) => e.textContent)
    expect(rendered).toHaveLength(topLevel.length)
    for (const entry of topLevel) {
      if (entry.kind === "separator") continue
      expect(rendered.some((t) => t?.includes(entry.title))).toBe(true)
    }
  })

  // Both first-load entries must reach BOTH presentations from the one model.
  // This is the desktop half; `AppMenuSheet.test.tsx` has the mobile twin.
  it("offers both first-load screens at the top level", async () => {
    render(<AppMenu />)
    fireEvent.click(screen.getByRole("button", { name: /^settings$/i }))
    await screen.findByRole("menu")

    const rendered = screen.getAllByRole("menuitem").map((e) => e.textContent)
    expect(rendered.some((t) => t?.includes("Welcome screen"))).toBe(true)
    expect(rendered.some((t) => t?.includes("What's new"))).toBe(true)
  })

  it("marks submenu triggers with aria-haspopup", async () => {
    render(<AppMenu />)
    fireEvent.click(screen.getByRole("button", { name: /^settings$/i }))
    await screen.findByRole("menu")
    const subTriggers = document.querySelectorAll(
      '[data-slot="dropdown-menu-sub-trigger"]',
    )
    const submenus = appMenuModel({
      ghAvailable: true,
      githubIntegrationEnabled: true,
      canSignOut: false,
      layout: { shown: "computer", choice: null },
    }).filter((e) => e.kind === "submenu")
    expect(subTriggers).toHaveLength(submenus.length)
    for (const t of subTriggers) {
      expect(t.getAttribute("aria-haspopup")).toBe("menu")
      expect(t.getAttribute("role")).toBe("menuitem")
    }
  })

  // The menu is anchored to the app's RIGHT edge, so a submenu opening to the
  // right would run off-screen. base-ui's positioner collision-flips, but the
  // flip needs real layout (jsdom has none), so we state the intent explicitly
  // rather than relying on it. This asserts the intent reaches the positioner.
  it("opens submenus to the left", async () => {
    render(<AppMenu />)
    fireEvent.click(screen.getByRole("button", { name: /^settings$/i }))
    await screen.findByRole("menu")
    fireEvent.click(
      document.querySelector('[data-slot="dropdown-menu-sub-trigger"]')!,
    )
    await settle()
    const subContent = document.querySelector(
      '[data-slot="dropdown-menu-sub-content"]',
    )
    expect(subContent?.getAttribute("data-side")).toBe("left")
  })

  it("expands a submenu and shows its children", async () => {
    render(<AppMenu />)
    fireEvent.click(screen.getByRole("button", { name: /^settings$/i }))
    await screen.findByRole("menu")
    const sortTrigger = screen.getByText("Sort agents by")
    fireEvent.click(sortTrigger)
    await settle()
    expect(screen.getByText("Recently updated")).toBeTruthy()
    expect(screen.getByText("Created")).toBeTruthy()
    expect(screen.getByText("Name")).toBeTruthy()
  })

  // The creation submenus share their lists with the launcher's New dialog:
  // same items, same store actions, same gh gating. This is the desktop half;
  // the sheet test has the mobile twin.
  it("expands the New submenu and routes a variant to its store action", async () => {
    render(<AppMenu />)
    fireEvent.click(screen.getByRole("button", { name: /^settings$/i }))
    await screen.findByRole("menu")
    fireEvent.click(screen.getByText("New"))
    await settle()
    expect(screen.getByText("New agent…")).toBeTruthy()
    expect(screen.getByText("New agent from PR…")).toBeTruthy()
    expect(screen.getByText("New agent from existing worktree…")).toBeTruthy()
    // The terminal rides along in the same submenu, and it is the cog's only
    // route to it now that the top-level entry is gone.
    expect(screen.getByText("New standalone terminal in your home folder")).toBeTruthy()
    fireEvent.click(screen.getByText("New agent from PR…"))
    expect(openCreateAgentFromPr).toHaveBeenCalledWith(null)
  })

  it("opens a standalone terminal from the New submenu", async () => {
    render(<AppMenu />)
    fireEvent.click(screen.getByRole("button", { name: /^settings$/i }))
    await screen.findByRole("menu")
    fireEvent.click(screen.getByText("New"))
    await settle()
    fireEvent.click(screen.getByText("New standalone terminal in your home folder"))
    expect(createStandaloneTerminal).toHaveBeenCalledOnce()
  })

  it("hides the from-PR variant when gh is unavailable", async () => {
    ghAvailable = false
    render(<AppMenu />)
    fireEvent.click(screen.getByRole("button", { name: /^settings$/i }))
    await screen.findByRole("menu")
    fireEvent.click(screen.getByText("New"))
    await settle()
    expect(screen.getByText("New agent…")).toBeTruthy()
    expect(screen.queryByText("New agent from PR…")).toBeNull()
  })

  it("expands the Add project submenu and routes a variant to its store action", async () => {
    render(<AppMenu />)
    fireEvent.click(screen.getByRole("button", { name: /^settings$/i }))
    await screen.findByRole("menu")
    fireEvent.click(screen.getByText("Add project"))
    await settle()
    expect(screen.getByText("Initialize a repository…")).toBeTruthy()
    fireEvent.click(screen.getByText("Clone a repository…"))
    expect(openCloneProject).toHaveBeenCalledOnce()
    expect(openAddProject).not.toHaveBeenCalled()
  })

  it("closes on Escape and returns focus to the trigger", async () => {
    render(<AppMenu />)
    const trigger = screen.getByRole("button", { name: /^settings$/i })
    fireEvent.click(trigger)
    await screen.findByRole("menu")
    fireEvent.keyDown(document.activeElement ?? document.body, {
      key: "Escape",
    })
    await settle()
    expect(screen.queryByRole("menu")).toBeNull()
    expect(document.activeElement).toBe(trigger)
  })

  it("calls openCustomizeWebapp when Preferences is chosen", async () => {
    render(<AppMenu />)
    fireEvent.click(screen.getByRole("button", { name: /^settings$/i }))
    await screen.findByRole("menu")
    fireEvent.click(screen.getByText("Preferences…"))
    expect(openCustomizeWebapp).toHaveBeenCalledOnce()
  })

  it("renders every non-separator entry with an icon", async () => {
    render(<AppMenu />)
    fireEvent.click(screen.getByRole("button", { name: /^settings$/i }))
    await screen.findByRole("menu")
    for (const item of screen.getAllByRole("menuitem")) {
      expect(item.querySelector("svg"), item.textContent ?? "").toBeTruthy()
    }
  })

  it("does not bind a keyboard shortcut to open itself", async () => {
    render(<AppMenu />)
    for (const init of [
      { key: "k", ctrlKey: true },
      { key: "k", metaKey: true },
    ]) {
      fireEvent.keyDown(window, init)
      await settle()
      expect(screen.queryByRole("menu")).toBeNull()
    }
  })

  it("walks the whole model without a submenu losing entries", () => {
    // Guards the recursion contract the renderer depends on.
    const model = appMenuModel({
      ghAvailable: true,
      githubIntegrationEnabled: true,
      canSignOut: false,
      layout: { shown: "computer", choice: null },
    })
    expect(walk(model).length).toBeGreaterThan(model.length)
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
    render(<AppMenu />)
    fireEvent.click(screen.getByRole("button", { name: /^settings$/i }))
    await screen.findByRole("menu")
    expect(screen.getByRole("menuitem", { name: "Sign out" })).toBeTruthy()
  })

  it("is absent where there is no session to end", async () => {
    render(<AppMenu />)
    fireEvent.click(screen.getByRole("button", { name: /^settings$/i }))
    await screen.findByRole("menu")
    expect(screen.queryByRole("menuitem", { name: "Sign out" })).toBeNull()
  })
})
