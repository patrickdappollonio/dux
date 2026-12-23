// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"

// Every store action an entry can reach, as spies: the corner must run the
// shared creation lists' own actions, never a copy of them.
const { calls, spy, state } = vi.hoisted(() => {
  const calls: string[] = []
  const spy =
    (name: string) =>
    (...args: unknown[]) =>
      void calls.push(
        args.length ? `${name}(${args.map(String).join(", ")})` : name,
      )
  return { calls, spy, state: { current: {} as Record<string, unknown> } }
})
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    WORKSPACE_UNREACHABLE_REASON: actual.WORKSPACE_UNREACHABLE_REASON,
    isWorkspaceUnreachable: actual.isWorkspaceUnreachable,
    useDuxSelector: (select: (s: unknown) => unknown) => select(state.current),
    openAgentTerminalPicker: spy("openAgentTerminalPicker"),
    createStandaloneTerminal: spy("createStandaloneTerminal"),
    openNewAgentPicker: spy("openNewAgentPicker"),
    openCreateAgentFromPr: spy("openCreateAgentFromPr"),
    openStandaloneAgentPicker: spy("openStandaloneAgentPicker"),
    openAddProject: spy("openAddProject"),
    openAddProjectForInit: spy("openAddProjectForInit"),
    openCloneProject: spy("openCloneProject"),
  }
})

import { LauncherCorner } from "@/components/LauncherCorner"

function seed({ projects = 1, sessions = 1 } = {}) {
  state.current = {
    bootstrap: { gh_available: true },
    spine: {
      projects: Array.from({ length: projects }, (_, i) => ({ id: `p${i}` })),
      sessions: Array.from({ length: sessions }, (_, i) => ({ id: `s${i}` })),
    },
  }
}

const settle = () => new Promise((r) => setTimeout(r, 40))

async function openMenu() {
  fireEvent.click(screen.getByRole("button", { name: "More ways to start" }))
  await screen.findByRole("menu")
  await settle()
}

// A menu entry by the title it shows above its sentence.
const entry = (title: string) =>
  screen
    .getAllByRole("menuitem")
    .find((item) => item.querySelector("[data-entry-title]")?.textContent === title)

// What a holder's own `[&...]:utility` arbitrary variants apply to an element,
// as the browser would read them: each variant becomes its selector, rooted at
// the holder, and applies wherever that selector matches.
function appliedVariants(holder: Element, element: Element) {
  const applied: string[] = []
  for (const token of holder.className.split(/\s+/)) {
    const rule = /^\[(&.+)\]:([\w-]+)$/.exec(token)
    if (!rule) continue
    const selector = rule[1].replace(/&/g, ":scope").replace(/_/g, " ")
    if (Array.from(holder.querySelectorAll(selector)).includes(element)) {
      applied.push(rule[2])
    }
  }
  return applied
}

const squaredCorners = (element: Element) =>
  appliedVariants(element.closest('[data-slot="button-group"]')!, element).filter(
    (utility) => /^rounded-[lr]-none$/.test(utility),
  )

beforeEach(() => {
  calls.length = 0
  seed()
})
afterEach(() => cleanup())

describe("LauncherCorner", () => {
  // The two halves meet flush, so a focused half's ring overlaps its neighbour;
  // the shared button group lifts whichever child holds keyboard focus. A
  // browser check: Tab onto each half and its ring is drawn over the other.
  it("lifts the focused half over its neighbour", () => {
    render(<LauncherCorner />)
    const main = screen.getByRole("button", { name: /New agent/ })
    const more = screen.getByRole("button", { name: "More ways to start" })
    expect(main.parentElement).toBe(more.parentElement)
    expect(main.parentElement!.className).toContain("[&>*]:focus-visible:z-10")
    expect(main.parentElement!.className).toContain("[&>*]:focus-visible:relative")
  })

  it("opens the New agent project picker from its main half", () => {
    render(<LauncherCorner />)
    fireEvent.click(screen.getByRole("button", { name: "New agent…" }))
    expect(calls).toEqual(["openNewAgentPicker(new)"])
  })

  it("names its menu half and says it opens a menu", () => {
    render(<LauncherCorner />)
    const more = screen.getByRole("button", { name: "More ways to start" })
    expect(more.getAttribute("aria-haspopup")).toBe("menu")
  })

  it.each([
    ["New agent from PR…", "Start an agent on a GitHub pull request's branch, in its own copy of the project.", "openCreateAgentFromPr(null)"],
    ["New agent from existing worktree…", "Start an agent in a worktree the project already has, one an earlier agent left behind or one you made. Its branch and files stay as they are.", "openNewAgentPicker(from_worktree)"],
    ["New standalone agent…", "An agent that works right in a folder and edits the files there. No branch, no copy, no git needed.", "openStandaloneAgentPicker"],
    ["New terminal for an agent…", "Open a command line in an agent's copy of the code, to run its tests or look around beside it.", "openAgentTerminalPicker"],
    ["New standalone terminal", "A shell in your home folder, with no agent. Opens right away.", "createStandaloneTerminal"],
    ["Add project…", "Add a git repository that is already on this computer. Nothing is copied.", "openAddProject"],
    ["Clone a repository…", "Download a repository and add it as a project.", "openCloneProject"],
    ["Initialize a repository…", "Make a folder a new git repository and add it as a project. dux may add a starter .gitignore; nothing else in it changes.", "openAddProjectForInit"],
  ])("lists %s with its sentence and runs the shared action", async (title, sentence, action) => {
    render(<LauncherCorner />)
    await openMenu()
    const item = entry(title)!
    expect(item.textContent).toBe(title + sentence)
    fireEvent.click(item)
    expect(calls).toEqual([action])
  })

  it("groups the entries under Agents, Terminals and Projects, without the main half's", async () => {
    render(<LauncherCorner />)
    await openMenu()
    expect(
      Array.from(document.querySelectorAll('[data-slot="dropdown-menu-label"]')).map(
        (label) => label.textContent,
      ),
    ).toEqual(["Agents", "Terminals", "Projects"])
    expect(entry("New agent…")).toBeUndefined()
    expect(screen.getAllByRole("menuitem")).toHaveLength(8)
  })

  it("disables what needs a project on a confirmed-empty workspace, as the dialog does", async () => {
    seed({ projects: 0, sessions: 0 })
    render(<LauncherCorner />)
    await openMenu()
    const disabled = (title: string) =>
      entry(title)!.getAttribute("aria-disabled") === "true"
    expect(disabled("New agent from PR…")).toBe(true)
    expect(disabled("New agent from existing worktree…")).toBe(true)
    expect(disabled("New terminal for an agent…")).toBe(true)
    expect(disabled("New standalone agent…")).toBe(false)
    expect(disabled("New standalone terminal")).toBe(false)
    expect(disabled("Add project…")).toBe(false)
    expect(
      screen.getByText("Add a project first, then start agents on it."),
    ).toBeTruthy()
  })

  it("ties the entries that wait for a project to the lead sentence, and leaves the rest alone", async () => {
    seed({ projects: 0, sessions: 0 })
    render(<LauncherCorner />)
    await openMenu()
    const lead = screen.getByText("Add a project first, then start agents on it.")
    expect(lead.id).not.toBe("")
    const describedBy = (title: string) => entry(title)!.getAttribute("aria-describedby")
    expect(describedBy("New agent from PR…")).toBe(lead.id)
    expect(describedBy("New agent from existing worktree…")).toBe(lead.id)
    // Waiting for an agent is a different thing the lead does not say: this
    // row is described by its own no-agents line, which is another element.
    const agentLine = document.getElementById(describedBy("New terminal for an agent…") ?? "")
    expect(agentLine?.textContent).toBe(
      "There are no agents yet. Create an agent first, then open a terminal for it.",
    )
    expect(agentLine).not.toBe(lead)
    expect(describedBy("Add project…")).toBeNull()
  })

  it("says there are no agents beneath New terminal for an agent, on a confirmed zero only", async () => {
    const SENTENCE = "There are no agents yet. Create an agent first, then open a terminal for it."
    seed({ projects: 1, sessions: 0 })
    render(<LauncherCorner />)
    await openMenu()
    const item = entry("New terminal for an agent…")!
    expect(item.getAttribute("aria-disabled")).toBe("true")
    const why = document.getElementById(item.getAttribute("aria-describedby") ?? "")
    expect(why?.textContent).toBe(SENTENCE)
    expect(item.nextElementSibling?.contains(why ?? null)).toBe(true)
    expect(screen.getAllByText(SENTENCE)).toHaveLength(1)
    cleanup()

    // A spine that has not arrived is not a zero.
    state.current = { bootstrap: { gh_available: true }, spine: null }
    render(<LauncherCorner />)
    await openMenu()
    expect(screen.queryByText(SENTENCE)).toBeNull()
    cleanup()

    seed()
    render(<LauncherCorner />)
    await openMenu()
    expect(screen.queryByText(SENTENCE)).toBeNull()
  })

  it("names nothing when the workspace has a project", async () => {
    render(<LauncherCorner />)
    await openMenu()
    for (const item of screen.getAllByRole("menuitem")) {
      expect(item.hasAttribute("aria-describedby")).toBe(false)
    }
  })

  it("leaves the from-PR entry out where gh is not available", async () => {
    state.current = { ...state.current, bootstrap: { gh_available: false } }
    render(<LauncherCorner />)
    await openMenu()
    expect(entry("New agent from PR…")).toBeUndefined()
  })

  it("says dux cannot be reached where the New control was while the initial workspace read has failed, then returns once the workspace arrives", async () => {
    const { WORKSPACE_UNREACHABLE_REASON } = await import("@/lib/store")
    state.current = {
      bootstrap: { gh_available: true },
      spine: null,
      workspaceError: "dux's engine could not be reached. Try again in a moment.",
    }
    const { rerender } = render(<LauncherCorner />)
    expect(screen.queryByRole("button", { name: /New agent/ })).toBeNull()
    expect(screen.queryByRole("button", { name: "More ways to start" })).toBeNull()
    expect(screen.getByText(WORKSPACE_UNREACHABLE_REASON)).toBeTruthy()

    seed()
    rerender(<LauncherCorner />)
    expect(screen.queryByText(WORKSPACE_UNREACHABLE_REASON)).toBeNull()
    expect(screen.getByRole("button", { name: "New agent…" })).toBeTruthy()
    expect(screen.getByRole("button", { name: "More ways to start" })).toBeTruthy()
  })
  // The sidebar footer and the phone hub's bottom bar, whose menu is a sheet.
  describe.each([
    ["a computer", 1024],
    ["a phone", 390],
  ])("on %s", (_, width) => {
    const desktopWidth = window.innerWidth
    beforeEach(() => {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: width })
    })
    afterEach(() => {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: desktopWidth })
    })

    it("keeps the menu half's outer corners round, with its menu closed and open", async () => {
      render(<LauncherCorner />)
      const more = screen.getByRole("button", { name: "More ways to start" })
      const main = screen.getByRole("button", { name: "New agent…" })
      expect(squaredCorners(more)).toEqual(["rounded-l-none"])
      expect(squaredCorners(main)).toEqual(["rounded-r-none"])
      await openMenu()
      expect(squaredCorners(more)).toEqual(["rounded-l-none"])
      expect(squaredCorners(main)).toEqual(["rounded-r-none"])
    })

    it("points its menu half's chevron down while closed and up while open", async () => {
      render(<LauncherCorner />)
      const more = screen.getByRole("button", { name: "More ways to start" })
      const chevron = more.querySelector("svg")!
      const rotated = () => appliedVariants(more, chevron).includes("rotate-180")
      expect(rotated()).toBe(false)
      await openMenu()
      expect(rotated()).toBe(true)
    })
  })
})
