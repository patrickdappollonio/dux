// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react"
import { computeAccessibleDescription, computeAccessibleName } from "dom-accessibility-api"

import type { DuxState } from "@/lib/store"
import { installBootStubs } from "@/test/bootStubs"

// Override `useDux` so the picker reads our seeded state, and replace the store
// actions each project row dispatches with spies so we can assert exactly which
// hand-off the click fires (and that the "new" intent does NOT create an agent
// straight from the picker). The rest of the real store exports stay intact.
let mockState: DuxState
const openCreateAgent = vi.fn()
const openCreateAgentFromPr = vi.fn()
const openAttachWorktree = vi.fn()
const openAddProject = vi.fn()
const closeNewAgentPicker = vi.fn()
const openStandaloneAgentPicker = vi.fn()
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    openCreateAgent: (...args: unknown[]) => openCreateAgent(...args),
    openCreateAgentFromPr: (...args: unknown[]) => openCreateAgentFromPr(...args),
    openAttachWorktree: (...args: unknown[]) => openAttachWorktree(...args),
    openAddProject: (...args: unknown[]) => openAddProject(...args),
    closeNewAgentPicker: (...args: unknown[]) => closeNewAgentPicker(...args),
    openStandaloneAgentPicker: (...args: unknown[]) =>
      openStandaloneAgentPicker(...args),
  }
})

// ProjectMenuItems only mounts inside the (closed) row ⋯ menu, but it reads the
// store on import; keep the tests focused by rendering nothing for it.
// The props it was last rendered with are kept, so a test can check what the
// picker hands its row menus.
let menuItemsProps: { id: string; onLeave?: () => void } | null = null
vi.mock("@/components/ProjectMenuItems", () => ({
  ProjectMenuItems: (props: { id: string; onLeave?: () => void }) => {
    menuItemsProps = props
    return null
  },
}))

// The real store boots on import (localStorage + bootstrap fetch). jsdom doesn't
// provide those as bare globals, so stub them before the component loads.
installBootStubs()

const { NewAgentPickerDialog } = await import("./NewAgentPickerDialog")

type Intent = DuxState["newAgentPickerIntent"]

function seed(intent: Intent = "new", extra: Partial<DuxState> = {}) {
  mockState = {
    newAgentPickerOpen: true,
    newAgentPickerIntent: intent,
    ...extra,
    spine: {
      projects: [
        { id: "p1", name: "acme", default_provider: "claude" },
        { id: "p2", name: "beta", default_provider: "codex" },
      ],
      sessions: [],
    },
  } as unknown as DuxState
}

beforeEach(() => {
  installBootStubs()
  vi.clearAllMocks()
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe("NewAgentPickerDialog", () => {
  // What the user typed is a value, so the empty state shows it as the shared
  // chip rather than in quotes.
  it("names the search that matched nothing as a chip", () => {
    seed("new")
    render(<NewAgentPickerDialog />)
    fireEvent.change(screen.getByLabelText("Search projects"), {
      target: { value: "zzz" },
    })
    const empty = screen.getByText(/No projects match/)
    expect(empty.textContent).toBe("No projects match zzz.")
    expect(screen.getByText("zzz", { selector: "code" })).toBeTruthy()
  })

  // A search-type field clears itself on Escape, which here also closes the
  // dialog, and Chromium draws a clear button of its own in it.
  it("searches in a plain text field", () => {
    seed("new")
    render(<NewAgentPickerDialog />)
    expect((screen.getByLabelText("Search projects") as HTMLInputElement).type).toBe("text")
  })

  // New agent… and New terminal from a row's menu take the user somewhere
  // else, so the picker must not stay open over where they land.
  it("closes the picker before a row menu item that leaves it", async () => {
    seed("new")
    menuItemsProps = null
    render(<NewAgentPickerDialog />)
    fireEvent.click(screen.getAllByLabelText("Project actions")[0])
    await waitFor(() => expect(menuItemsProps).not.toBeNull())
    expect(menuItemsProps!.onLeave).toBeTypeOf("function")
    menuItemsProps!.onLeave!()
    expect(closeNewAgentPicker).toHaveBeenCalledTimes(1)
  })

  it("opens the create-agent name dialog for the clicked project in the new intent", () => {
    seed("new")
    render(<NewAgentPickerDialog />)
    fireEvent.click(screen.getByRole("button", { name: /acme/ }))
    // The row hands off to the shared name dialog (which honors the pet-name /
    // copy-changes config); it must NOT create the agent directly here.
    expect(openCreateAgent).toHaveBeenCalledTimes(1)
    expect(openCreateAgent).toHaveBeenCalledWith("p1")
    expect(closeNewAgentPicker).toHaveBeenCalledTimes(1)
  })

  describe("picking from the search field", () => {
    function seedFront() {
      mockState = {
        newAgentPickerOpen: true,
        newAgentPickerIntent: "new",
        spine: {
          projects: [
            { id: "p1", name: "front-door", default_provider: "claude" },
            { id: "p2", name: "backend", default_provider: "claude" },
            { id: "p3", name: "frontier", default_provider: "claude" },
          ],
          sessions: [],
        },
      } as unknown as DuxState
    }

    function typeQuery(value: string): HTMLElement {
      const search = screen.getByLabelText("Search projects")
      fireEvent.change(search, { target: { value } })
      return search
    }

    it("opens the first match on Enter", () => {
      seedFront()
      render(<NewAgentPickerDialog />)
      fireEvent.keyDown(typeQuery("front"), { key: "Enter" })
      expect(openCreateAgent).toHaveBeenCalledTimes(1)
      expect(openCreateAgent).toHaveBeenCalledWith("p1")
    })

    it("moves to the second match with Down, then opens it on Enter", () => {
      seedFront()
      render(<NewAgentPickerDialog />)
      const search = typeQuery("front")
      fireEvent.keyDown(search, { key: "ArrowDown" })
      fireEvent.keyDown(search, { key: "Enter" })
      expect(openCreateAgent).toHaveBeenCalledTimes(1)
      expect(openCreateAgent).toHaveBeenCalledWith("p3")
    })

    it("does nothing on Enter when nothing matches", () => {
      seedFront()
      render(<NewAgentPickerDialog />)
      fireEvent.keyDown(typeQuery("zzz"), { key: "Enter" })
      expect(openCreateAgent).not.toHaveBeenCalled()
      expect(closeNewAgentPicker).not.toHaveBeenCalled()
    })
  })

  it("does not render a provider selector or a Create button in the new intent", () => {
    seed("new")
    render(<NewAgentPickerDialog />)
    // Provider is chosen post-creation via the agent ⋯ menu, so no provider pills
    // and no in-picker Create button remain.
    expect(screen.queryByRole("button", { name: "Create agent" })).toBeNull()
    expect(screen.queryByRole("button", { name: "claude" })).toBeNull()
    expect(screen.queryByRole("button", { name: "codex" })).toBeNull()
  })

  it("hands off to the from-PR dialog on row click in the from_pr intent", () => {
    seed("from_pr")
    render(<NewAgentPickerDialog />)
    fireEvent.click(screen.getByRole("button", { name: /beta/ }))
    expect(openCreateAgentFromPr).toHaveBeenCalledWith("p2")
    expect(openCreateAgent).not.toHaveBeenCalled()
    expect(closeNewAgentPicker).toHaveBeenCalledTimes(1)
  })

  it("hands off to the attach-worktree dialog on row click in the from_worktree intent", () => {
    seed("from_worktree")
    render(<NewAgentPickerDialog />)
    fireEvent.click(screen.getByRole("button", { name: /acme/ }))
    // `true` marks the drill-down, which is what earns the Worktrees dialog a
    // Back control returning to this list.
    expect(openAttachWorktree).toHaveBeenCalledWith("p1", true)
    expect(openCreateAgent).not.toHaveBeenCalled()
    expect(closeNewAgentPicker).toHaveBeenCalledTimes(1)
  })

  it("labels each project row with its worktree count in the from_worktree intent", () => {
    // The dead end this fixes: drilling into a project only to find nothing.
    // An empty project stays listed and stays clickable, because disabling it
    // gives no reason and reads as broken.
    seed("from_worktree", {
      projectWorktreeCounts: { p1: 3, p2: 0 },
    } as Partial<DuxState>)
    render(<NewAgentPickerDialog />)
    expect(screen.getByRole("button", { name: /acme/ }).textContent).toContain(
      "3 worktrees",
    )
    const beta = screen.getByRole("button", { name: /beta/ })
    expect(beta.textContent).toContain("none")
    expect(beta.hasAttribute("disabled")).toBe(false)
  })

  it("labels rows with agent counts in the other intents", () => {
    // The worktree count replaces the agent count only in the worktree intent;
    // the create flows still care about agents.
    seed("new", { projectWorktreeCounts: { p1: 3 } } as Partial<DuxState>)
    render(<NewAgentPickerDialog />)
    expect(screen.getByRole("button", { name: /acme/ }).textContent).toContain(
      "0 agents",
    )
  })

  it("lists projects most recently touched first", () => {
    // acme is stored second and was added first, but it just received an agent,
    // so it leads the more recently added beta.
    mockState = {
      newAgentPickerOpen: true,
      newAgentPickerIntent: "new",
      spine: {
        projects: [
          {
            id: "p2",
            name: "beta",
            default_provider: "codex",
            created_at: "2026-07-02T09:00:00Z",
          },
          {
            id: "p1",
            name: "acme",
            default_provider: "claude",
            created_at: "2026-07-01T09:00:00Z",
          },
        ],
        sessions: [
          {
            id: "a1",
            workspace: { kind: "managed", project_id: "p1" },
            created_at: "2026-07-05T09:00:00Z",
          },
        ],
      },
    } as unknown as DuxState
    render(<NewAgentPickerDialog />)
    const names = screen
      .getAllByRole("button")
      .map((button) => button.textContent ?? "")
      .filter((text) => text.includes("acme") || text.includes("beta"))
    expect(names[0]).toContain("acme")
    expect(names[1]).toContain("beta")
  })

  it("keeps the recency order inside a narrowed candidate set", () => {
    // A pull-request reference matched acme and beta; gamma is out of the set,
    // and the two that remain lead with the one touched most recently.
    mockState = {
      newAgentPickerOpen: true,
      newAgentPickerIntent: "from_pr",
      newAgentPickerOnlyIds: ["p1", "p2"],
      spine: {
        projects: [
          {
            id: "p1",
            name: "acme",
            default_provider: "claude",
            created_at: "2026-07-01T09:00:00Z",
          },
          {
            id: "p2",
            name: "beta",
            default_provider: "codex",
            created_at: "2026-07-06T09:00:00Z",
          },
          {
            id: "p3",
            name: "gamma",
            default_provider: "claude",
            created_at: "2026-07-20T09:00:00Z",
          },
        ],
        sessions: [],
      },
    } as unknown as DuxState
    render(<NewAgentPickerDialog />)
    const names = screen
      .getAllByRole("button")
      .map((button) => button.textContent ?? "")
      .filter((text) => /acme|beta|gamma/.test(text))
    expect(names).toHaveLength(2)
    expect(names[0]).toContain("beta")
    expect(names[1]).toContain("acme")
  })

  // The order is snapshotted at open, so a spine update while the picker is up
  // cannot slide a row out from under the pointer.
  describe("the order frozen at open", () => {
    function projectRows(): string[] {
      return screen
        .getAllByRole("button")
        .map((button) => button.textContent ?? "")
        .filter((text) => /acme|beta|gamma/.test(text))
    }

    function stateWith(
      projects: unknown[],
      sessions: unknown[] = [],
    ): DuxState {
      return {
        newAgentPickerOpen: true,
        newAgentPickerIntent: "new",
        spine: { projects, sessions },
      } as unknown as DuxState
    }

    const acme = {
      id: "p1",
      name: "acme",
      default_provider: "claude",
      created_at: "2026-07-01T09:00:00Z",
    }
    const beta = {
      id: "p2",
      name: "beta",
      default_provider: "codex",
      created_at: "2026-07-02T09:00:00Z",
    }
    const agentOnAcme = {
      id: "a1",
      workspace: { kind: "managed", project_id: "p1" },
      created_at: "2026-07-05T09:00:00Z",
    }

    it("does not move a row when a newer agent would re-sort the list", () => {
      mockState = stateWith([beta, acme], [agentOnAcme])
      const { rerender } = render(<NewAgentPickerDialog />)
      expect(projectRows()[0]).toContain("acme")

      // beta now holds the newest agent, so a live sort would lift it.
      mockState = stateWith(
        [beta, acme],
        [
          agentOnAcme,
          {
            id: "a2",
            workspace: { kind: "managed", project_id: "p2" },
            created_at: "2026-07-09T09:00:00Z",
          },
        ],
      )
      rerender(<NewAgentPickerDialog />)

      const rows = projectRows()
      expect(rows[0]).toContain("acme")
      expect(rows[1]).toContain("beta")
    })

    it("drops a project that is removed while the picker is open", () => {
      mockState = stateWith([beta, acme], [agentOnAcme])
      const { rerender } = render(<NewAgentPickerDialog />)

      mockState = stateWith([beta], [])
      rerender(<NewAgentPickerDialog />)

      expect(projectRows().map((text) => text.replace(/\s+/g, " "))).toHaveLength(
        1,
      )
      expect(projectRows()[0]).toContain("beta")
    })

    it("puts a project added while the picker is open at the bottom", () => {
      mockState = stateWith([beta, acme], [agentOnAcme])
      const { rerender } = render(<NewAgentPickerDialog />)

      // Freshly added, so a live sort would put it first.
      mockState = stateWith(
        [
          beta,
          acme,
          {
            id: "p3",
            name: "gamma",
            default_provider: "claude",
            created_at: "2026-07-20T09:00:00Z",
          },
        ],
        [agentOnAcme],
      )
      rerender(<NewAgentPickerDialog />)

      const rows = projectRows()
      expect(rows[0]).toContain("acme")
      expect(rows[1]).toContain("beta")
      expect(rows[2]).toContain("gamma")
    })
  })

  // The picker takes as the person's only the project that the add sent from
  // its button says it made, whenever that and the project arrive.
  describe("a project added through the Add a new project button", () => {
    const rowNames = () =>
      screen
        .getAllByRole("button")
        .map((button) => button.textContent ?? "")
        .filter((text) => /acme|beta|gamma|delta/.test(text))

    function stateWith(names: string[], extra: Partial<DuxState> = {}): DuxState {
      return {
        newAgentPickerOpen: true,
        newAgentPickerIntent: "new",
        addProjectOpen: false,
        projectAddsSent: 0,
        projectAddMade: null,
        spine: {
          projects: names.map((name) => ({
            id: `id-${name}`,
            name,
            default_provider: "claude",
          })),
          sessions: [],
        },
        ...extra,
      } as unknown as DuxState
    }

    const madeGamma = { projectAddsSent: 1, projectAddMade: { add: 1, id: "id-gamma" } }

    function expectRows(names: string[]) {
      const rows = rowNames()
      expect(rows).toHaveLength(names.length)
      names.forEach((name, at) => expect(rows[at]).toContain(name))
    }

    function pressEnter() {
      fireEvent.keyDown(screen.getByLabelText("Search projects"), { key: "Enter" })
    }

    function pressAddDoor() {
      fireEvent.click(screen.getByRole("button", { name: "Add a new project…" }))
    }

    it("shows the new project first, leaves the other rows in order, and opens it on Enter", () => {
      mockState = stateWith(["acme", "beta", "delta"])
      const { rerender } = render(<NewAgentPickerDialog />)
      pressAddDoor()
      expect(openAddProject).toHaveBeenCalledTimes(1)
      mockState = stateWith(["acme", "beta", "delta"], { addProjectOpen: true, projectAddsSent: 1 })
      rerender(<NewAgentPickerDialog />)
      mockState = stateWith(["acme", "beta", "delta", "gamma"], madeGamma)
      rerender(<NewAgentPickerDialog />)
      expectRows(["gamma", "acme", "beta", "delta"])
      pressEnter()
      expect(openCreateAgent).toHaveBeenCalledWith("id-gamma")
    })

    it("puts the new project first when the add names it before the project reaches the list", () => {
      mockState = stateWith(["acme", "beta"])
      const { rerender } = render(<NewAgentPickerDialog />)
      pressAddDoor()
      mockState = stateWith(["acme", "beta"], madeGamma)
      rerender(<NewAgentPickerDialog />)
      expectRows(["acme", "beta"])
      mockState = stateWith(["acme", "beta", "gamma"], madeGamma)
      rerender(<NewAgentPickerDialog />)
      expectRows(["gamma", "acme", "beta"])
    })

    it("leaves a project another device adds during the add at the bottom, whichever arrives first", () => {
      mockState = stateWith(["acme", "beta"])
      const { rerender } = render(<NewAgentPickerDialog />)
      pressAddDoor()
      mockState = stateWith(["acme", "beta", "delta"], { addProjectOpen: true, projectAddsSent: 1 })
      rerender(<NewAgentPickerDialog />)
      expectRows(["acme", "beta", "delta"])
      pressEnter()
      expect(openCreateAgent).not.toHaveBeenCalled()
      mockState = stateWith(["acme", "beta", "delta", "gamma"], madeGamma)
      rerender(<NewAgentPickerDialog />)
      expectRows(["gamma", "acme", "beta", "delta"])
    })

    it("leaves a project another device adds after the person's own at the bottom", () => {
      mockState = stateWith(["acme", "beta"])
      const { rerender } = render(<NewAgentPickerDialog />)
      pressAddDoor()
      mockState = stateWith(["acme", "beta", "gamma"], madeGamma)
      rerender(<NewAgentPickerDialog />)
      mockState = stateWith(["acme", "beta", "gamma", "delta"], madeGamma)
      rerender(<NewAgentPickerDialog />)
      expectRows(["gamma", "acme", "beta", "delta"])
    })

    // The add dialog cancelled, an add refused or failed, or no add dialog at
    // all: no add names a project, so one that appears is another device's.
    it.each([
      ["no add was sent", { projectAddsSent: 0, projectAddMade: null }],
      ["the add sent named no project", { projectAddsSent: 1, projectAddMade: null }],
      ["the project named came from an add sent before the button", {
        projectAddsSent: 1,
        projectAddMade: { add: 1, id: "id-gamma" },
      }],
    ] as const)("keeps a project that appears at the bottom, with Enter doing nothing, when %s", (_, after) => {
      const before = after.projectAddMade === null ? {} : after
      mockState = stateWith(["acme", "beta"], before)
      const { rerender } = render(<NewAgentPickerDialog />)
      pressAddDoor()
      mockState = stateWith(["acme", "beta", "gamma"], after)
      rerender(<NewAgentPickerDialog />)
      expectRows(["acme", "beta", "gamma"])
      pressEnter()
      expect(openCreateAgent).not.toHaveBeenCalled()
    })

    it("keeps a project another device adds at the bottom, with Enter doing nothing, when the button was never pressed", () => {
      mockState = stateWith(["acme", "beta"])
      const { rerender } = render(<NewAgentPickerDialog />)
      mockState = stateWith(["acme", "beta", "gamma"], madeGamma)
      rerender(<NewAgentPickerDialog />)
      expectRows(["acme", "beta", "gamma"])
      pressEnter()
      expect(openCreateAgent).not.toHaveBeenCalled()
    })

    // The count the dialog takes is the one at the first press, so the project
    // the first add made still counts when the button is pressed again.
    it("keeps the first press's count when the button is pressed again", () => {
      mockState = stateWith(["acme", "beta"])
      const { rerender } = render(<NewAgentPickerDialog />)
      pressAddDoor()
      mockState = stateWith(["acme", "beta", "gamma"], madeGamma)
      rerender(<NewAgentPickerDialog />)
      pressAddDoor()
      expectRows(["gamma", "acme", "beta"])
      pressEnter()
      expect(openCreateAgent).toHaveBeenCalledWith("id-gamma")
    })

    it("gives a second add from the same dialog the view and the keyboard after the highlight moved", () => {
      mockState = stateWith(["acme", "beta"])
      const { rerender } = render(<NewAgentPickerDialog />)
      pressAddDoor()
      mockState = stateWith(["acme", "beta", "gamma"], madeGamma)
      rerender(<NewAgentPickerDialog />)
      fireEvent.keyDown(screen.getByLabelText("Search projects"), { key: "ArrowDown" })
      pressAddDoor()
      const scrolled: Element[] = []
      Element.prototype.scrollIntoView = function (this: Element) {
        scrolled.push(this)
      }
      try {
        mockState = stateWith(["acme", "beta", "gamma", "delta"], {
          projectAddsSent: 2,
          projectAddMade: { add: 2, id: "id-delta" },
        })
        rerender(<NewAgentPickerDialog />)
        expectRows(["delta", "gamma", "acme", "beta"])
        expect(scrolled.at(-1)?.textContent).toContain("delta")
      } finally {
        delete (Element.prototype as Partial<Element>).scrollIntoView
      }
      pressEnter()
      expect(openCreateAgent).toHaveBeenCalledWith("id-delta")
    })

    // Every project this dialog's adds made stays above the rows it opened
    // with, the newest first, so an earlier one is not lost to a later add.
    it("keeps every project the dialog's adds made at the top, newest first", () => {
      mockState = stateWith(["acme", "beta"])
      const { rerender } = render(<NewAgentPickerDialog />)
      pressAddDoor()
      mockState = stateWith(["acme", "beta", "gamma"], madeGamma)
      rerender(<NewAgentPickerDialog />)
      pressAddDoor()
      mockState = stateWith(["acme", "beta", "gamma", "delta"], {
        projectAddsSent: 2,
        projectAddMade: { add: 2, id: "id-delta" },
      })
      rerender(<NewAgentPickerDialog />)
      expectRows(["delta", "gamma", "acme", "beta"])
      pressEnter()
      expect(openCreateAgent).toHaveBeenCalledWith("id-delta")
    })

    it("clears a filter typed before the button, so the project the add made shows first with the keyboard on it", () => {
      mockState = stateWith(["acme", "beta"])
      const { rerender } = render(<NewAgentPickerDialog />)
      const field = screen.getByLabelText("Search projects") as HTMLInputElement
      fireEvent.change(field, { target: { value: "ac" } })
      expectRows(["acme"])
      pressAddDoor()
      mockState = stateWith(["acme", "beta", "gamma"], madeGamma)
      rerender(<NewAgentPickerDialog />)
      expect(field.value).toBe("")
      expectRows(["gamma", "acme", "beta"])
      pressEnter()
      expect(openCreateAgent).toHaveBeenCalledWith("id-gamma")
    })

    // The add dialog gives the keyboard back to what had it when it opened.
    it("moves the keyboard to its own search field, not another dialog's, as the add dialog opens", async () => {
      const other = document.createElement("input")
      other.setAttribute("data-modal-search", "")
      document.body.prepend(other)
      try {
        mockState = stateWith(["acme", "beta"])
        render(<NewAgentPickerDialog />)
        // Under a fine pointer the dialog opens with the keyboard in its field.
        await waitFor(() =>
          expect(document.activeElement).toBe(screen.getByLabelText("Search projects")),
        )
        const door = screen.getByRole("button", { name: "Add a new project…" })
        door.focus()
        fireEvent.click(door)
        expect(document.activeElement).toBe(screen.getByLabelText("Search projects"))
      } finally {
        other.remove()
      }
    })

    // A finger's keyboard would rise with the field's focus.
    it("leaves the keyboard down under a coarse pointer as the add dialog opens", () => {
      vi.stubGlobal("matchMedia", (query: string) => ({
        matches: query === "(pointer: coarse)",
        addEventListener: () => {},
        removeEventListener: () => {},
      }))
      mockState = stateWith(["acme", "beta"])
      render(<NewAgentPickerDialog />)
      // The dialog knows its field once the field has had focus.
      const field = screen.getByLabelText("Search projects")
      field.focus()
      const door = screen.getByRole("button", { name: "Add a new project…" })
      door.focus()
      fireEvent.click(door)
      expect(document.activeElement).toBe(door)
    })

    it("scrolls the new first row into view", () => {
      const scrolled: Element[] = []
      const scrollIntoView = vi.fn(function (this: Element) {
        scrolled.push(this)
      })
      Element.prototype.scrollIntoView = scrollIntoView
      try {
        mockState = stateWith(["acme", "beta"])
        const { rerender } = render(<NewAgentPickerDialog />)
        pressAddDoor()
        mockState = stateWith(["acme", "beta", "gamma"], madeGamma)
        rerender(<NewAgentPickerDialog />)
        expect(scrolled.at(-1)?.textContent).toContain("gamma")
      } finally {
        delete (Element.prototype as Partial<Element>).scrollIntoView
      }
    })
  })

  it("gives the results list a fixed height so the modal does not resize as you type", () => {
    // Content-shift fix: the scroll region is a fixed h-72 (not max-h-72), so the
    // modal occupies the same space at 0, 1, or many results.
    seed("new")
    const { container } = render(<NewAgentPickerDialog />)
    expect(container.ownerDocument.querySelector(".h-72")).not.toBeNull()
    expect(container.ownerDocument.querySelector(".max-h-72")).toBeNull()
  })

  it("shrinks the list instead of clipping when the popup hits its viewport cap", () => {
    // Phone-keyboard pin (a finger must be able to scroll the New Agent modal):
    // the popup must NOT be overflow-hidden with a rigid
    // inner list. The idiom is a flex column whose list is the one shrinkable
    // child, so when the soft keyboard shrinks the popup's dvh cap the list
    // gives up height and the header + Add-project footer stay reachable; the
    // popup keeps its base overflow-y-auto as the last-resort scroll.
    seed("new")
    const { container } = render(<NewAgentPickerDialog />)
    const doc = container.ownerDocument
    const popup = doc.querySelector('[data-slot="dialog-content"]')
    expect(popup).not.toBeNull()
    expect(popup!.className).toContain("flex-col")
    expect(popup!.className).not.toContain("overflow-hidden")
    const list = doc.querySelector('[data-slot="scroll-area"]')
    expect(list).not.toBeNull()
    expect(list!.classList.contains("shrink")).toBe(true)
    expect(list!.classList.contains("shrink-0")).toBe(false)
    expect(list!.classList.contains("min-h-0")).toBe(true)
    // The list must be the ONLY child that gives way: header and footer pin
    // their height so shrinking cannot crush the controls themselves.
    const header = doc.querySelector('[data-slot="modal-header"]')
    expect(header!.className).toContain("shrink-0")
    expect(doc.querySelector('[data-slot="modal-footer"]')!.className).toContain("shrink-0")
  })

  // The phone report this pins: the picker opened as a card squeezed above a
  // keyboard its own search field had raised.
  it("covers a phone's screen and leaves the keyboard down", async () => {
    vi.stubGlobal("innerWidth", 390)
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: query === "(pointer: coarse)",
      addEventListener: () => {},
      removeEventListener: () => {},
    }))
    seed("new")
    render(<NewAgentPickerDialog />)
    const popup = document.querySelector<HTMLElement>('[data-slot="dialog-content"]')!
    expect(popup.dataset.presentation).toBe("cover")
    await waitFor(() => expect(document.activeElement).toBe(popup))
    expect(screen.getByRole("button", { name: "Close" })).toBeTruthy()
  })

  // The footer's second door: a standalone agent needs no project, so the
  // plain new-agent picker offers it beside Add a new project. The flows that
  // are about a project (from a PR, from a worktree) do not.
  describe("the footer", () => {
    const footer = () => document.querySelector<HTMLElement>('[data-slot="modal-footer"]')!
    const footerButtons = () => [...footer().querySelectorAll("button")]

    const named = (button: HTMLElement) => computeAccessibleName(button)

    it("offers Add a new project and Add standalone agent in the new intent", () => {
      seed("new")
      render(<NewAgentPickerDialog />)
      expect(footerButtons().map(named)).toEqual([
        "Add a new project…",
        "Add standalone agent…",
      ])
    })

    // The launcher's dropdown says these same sentences under its Add project
    // and New standalone agent entries.
    it("says under each action's title what it does, heard as its description", () => {
      seed("new")
      render(<NewAgentPickerDialog />)
      expect(
        footerButtons().map((b) => [b.textContent, computeAccessibleDescription(b)]),
      ).toEqual([
        [
          "Add a new project…Add a git repository that is already on this computer. Nothing is copied.",
          "Add a git repository that is already on this computer. Nothing is copied.",
        ],
        [
          "Add standalone agent…An agent that works right in a folder and edits the files there. No branch, no copy, no git needed.",
          "An agent that works right in a folder and edits the files there. No branch, no copy, no git needed.",
        ],
      ])
    })

    it.each(["from_pr", "from_worktree"] as const)(
      "offers only Add a new project in the %s intent",
      (intent) => {
        seed(intent)
        render(<NewAgentPickerDialog />)
        expect(
          screen.queryByRole("button", { name: "Add standalone agent…" }),
        ).toBeNull()
        expect(footerButtons().map(named)).toEqual([
          "Add a new project…",
        ])
      },
    )

    it("closes the picker before opening the standalone agent flow", () => {
      seed("new")
      render(<NewAgentPickerDialog />)
      fireEvent.click(
        screen.getByRole("button", { name: "Add standalone agent…" }),
      )
      expect(closeNewAgentPicker).toHaveBeenCalledTimes(1)
      expect(openStandaloneAgentPicker).toHaveBeenCalledTimes(1)
      expect(closeNewAgentPicker.mock.invocationCallOrder[0]).toBeLessThan(
        openStandaloneAgentPicker.mock.invocationCallOrder[0],
      )
      expect(openAddProject).not.toHaveBeenCalled()
    })

    it("gives both actions a leading icon", () => {
      seed("new")
      render(<NewAgentPickerDialog />)
      for (const button of footerButtons()) {
        expect(button.firstElementChild?.tagName.toLowerCase()).toBe("svg")
      }
    })

    it("sizes both actions from one explicit height token with the touch floor", () => {
      seed("new")
      render(<NewAgentPickerDialog />)
      const heights = footerButtons().map((b) =>
        b.className
          .split(" ")
          .filter((c) => /(^|:)(?:min-)?h-\d+$/.test(c))
          .sort()
          .join(" "),
      )
      expect(heights[0]).not.toBe("")
      expect(heights[1]).toBe(heights[0])
      expect(heights[0]).toContain("pointer-coarse:min-h-10")
    })

    // Half a phone's width wraps each label onto two lines beside its icon, so
    // a phone gives each action a row of its own, at least 40px tall.
    it("stacks the actions on a phone, each a finger tall", () => {
      vi.stubGlobal("innerWidth", 390)
      seed("new")
      render(<NewAgentPickerDialog />)
      expect(footer().className).toContain("grid-cols-1")
      for (const button of footerButtons()) {
        expect(button.className).toContain("min-h-10")
        // A label too long for the row wraps rather than truncating.
        expect(button.className).toContain("whitespace-normal")
      }
    })

    it("sets the two actions a gap apart, as outlined buttons", () => {
      seed("new")
      render(<NewAgentPickerDialog />)
      expect(footer().querySelector('[data-slot="footer-divider"]')).toBeNull()
      expect(footer().classList.contains("gap-2")).toBe(true)
      for (const button of footerButtons()) expect(button.className).toContain("border-border")
    })

    // jsdom cannot paint a focus ring, so the shared Button's ring classes are
    // what is pinned: a keyboard user tabbing to either action sees where they are.
    it("rings both actions under keyboard focus the way the shared Button does", () => {
      seed("new")
      render(<NewAgentPickerDialog />)
      for (const button of footerButtons()) {
        expect(button.className).toContain("outline-none")
        expect(button.className).toContain("focus-visible:ring-3")
        expect(button.className).toContain("focus-visible:ring-ring/50")
        expect(button.className).toContain("focus-visible:border-ring")
      }
    })

    it("disables the create doors with the shared reason when the workspace read fails while open", async () => {
      const { WORKSPACE_UNREACHABLE_REASON } = await import("@/lib/store")
      mockState = {
        newAgentPickerOpen: true,
        newAgentPickerIntent: "new",
        spine: null,
        workspaceError: null,
      } as unknown as DuxState
      const { rerender } = render(<NewAgentPickerDialog />)
      const addProject = screen.getByRole("button", { name: "Add a new project…" }) as HTMLButtonElement
      const addStandalone = screen.getByRole("button", { name: "Add standalone agent…" }) as HTMLButtonElement
      expect(addProject.disabled).toBe(false)
      expect(addStandalone.disabled).toBe(false)

      mockState = {
        newAgentPickerOpen: true,
        newAgentPickerIntent: "new",
        spine: null,
        workspaceError: "dux's engine is not running.",
      } as unknown as DuxState
      rerender(<NewAgentPickerDialog />)

      expect(addProject.disabled).toBe(true)
      expect(addStandalone.disabled).toBe(true)
      fireEvent.pointerMove(addProject.parentElement!)
      fireEvent.focus(addProject.parentElement!)
      expect((await screen.findAllByText(WORKSPACE_UNREACHABLE_REASON)).length).toBeGreaterThan(0)
      fireEvent.click(addProject)
      fireEvent.click(addStandalone)
      expect(openAddProject).not.toHaveBeenCalled()
      expect(openStandaloneAgentPicker).not.toHaveBeenCalled()
    })
  })

  // The project rows and their ⋯, under keyboard focus. Classes, because jsdom
  // cannot lay out or paint.
  describe("the rows' focus rings", () => {
    it("rings each row's own button the way the shared Button does", () => {
      seed("new")
      render(<NewAgentPickerDialog />)
      const rows = screen.getAllByTestId("project-row")
      expect(rows.length).toBeGreaterThan(0)
      for (const row of rows) {
        const button = row.querySelector(":scope > button")!
        expect(button.className).toContain("outline-none")
        expect(button.className).toContain("focus-visible:ring-3")
        expect(button.className).toContain("focus-visible:ring-ring/50")
      }
    })

    it("lets the ⋯ ring out of its clipping reveal wrapper under keyboard focus", () => {
      seed("new")
      render(<NewAgentPickerDialog />)
      for (const trigger of screen.getAllByLabelText("Project actions")) {
        expect(trigger.className).toContain("focus-visible:ring-3")
        const wrapper = trigger.parentElement!
        expect(wrapper.className).not.toMatch(/ring/)
        expect(wrapper.className).toContain("has-[:focus-visible]:overflow-visible")
      }
    })
  })
})
