// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react"

import { chip as nameChip } from "@/lib/prose"
import type { ConfirmAnswer, DuxState } from "@/lib/store"
import { deferred, walkConfirmAnswers, walkFocusBack, walkLateMade } from "@/test/confirmWaits"

const successes: string[] = []
vi.mock("@/lib/notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/notify")>()
  return {
    ...actual,
    notifySuccess: (...args: Parameters<typeof actual.notifySuccess>) => {
      successes.push(actual.noticeText(args[0]))
    },
  }
})
import type { ProjectShortcutListView } from "@/lib/types"

// The store is mocked: `useDux` reads seeded state and the actions are spies,
// so the test asserts what the dialog does with the rows the server sent.
let mockState: DuxState
// What the store's browse answers: the folder landed in, or null when the
// browse failed or was replaced.
let browseLands = true
const browseDir = vi.fn((path: string) =>
  Promise.resolve(browseLands ? path : null),
)
// dux takes each create unless a test holds or refuses it.
const went = (): Promise<ConfirmAnswer> => Promise.resolve({ kind: "went" })
const createStandaloneAgent = vi.fn(went)
const createStandaloneAgentInNewFolder = vi.fn(went)
const closeStandaloneAgentPicker = vi.fn()
vi.mock("@/lib/store", () => ({
  useDux: () => mockState,
  browseDir: (path: string) => browseDir(path),
  createStandaloneAgent: (...a: unknown[]) => createStandaloneAgent(...a),
  createStandaloneAgentInNewFolder: (...a: unknown[]) => createStandaloneAgentInNewFolder(...a),
  closeStandaloneAgentPicker: () => closeStandaloneAgentPicker(),
}))

// The generated name and the folder answers the name step asks the server for.
const agentName = vi.fn(() => Promise.resolve({ name: "brave-otter" }))
vi.mock("@/lib/browseApi", () => ({
  browseApi: { agentName: () => agentName() },
}))
let takenNames: string[] = []
let recordedAgents: Record<string, string> = {}
const newAgentFolder = vi.fn((name: string) =>
  Promise.resolve({
    root_label: "~/.config/dux/agents",
    folder_label: name === "" ? null : `~/.config/dux/agents/${name}`,
    taken: takenNames.includes(name) || name in recordedAgents,
    taken_by_agent: recordedAgents[name] ?? null,
  }),
)
vi.mock("@/lib/sessionsApi", () => ({
  sessionsApi: { newAgentFolder: (name: string) => newAgentFolder(name) },
}))

import { StandaloneAgentDialog } from "@/components/StandaloneAgentDialog"

const SHORTCUTS: ProjectShortcutListView = {
  caption: "Caption from the server.",
  rows: [
    {
      project_id: "p-site",
      name: "site",
      folder_label: "~/code/site",
      path: "/home/u/code/site",
      state: "available",
      reason: null,
    },
    {
      project_id: "p-api",
      name: "api",
      folder_label: "~/code/api",
      path: "/home/u/code/api",
      state: "already_has_agent",
      reason: "reason from the server",
    },
  ],
}

function seed(shortcuts: ProjectShortcutListView | null, projects = 2, randomize = true) {
  mockState = {
    bootstrap: {
      randomize_agent_names_by_default: randomize,
      available_providers: ["claude", "codex", "opencode"],
      global_default_provider: "codex",
    },
    spine: { projects: Array.from({ length: projects }, (_, i) => ({ id: `p-${i}` })) },
    standaloneAgentPickerOpen: true,
    standaloneProjectShortcuts: shortcuts,
    browsePath: "/home/u",
    browseEntries: [],
    browseLoading: false,
  } as unknown as DuxState
}

const shortcutRows = () =>
  Array.from(
    document.querySelectorAll<HTMLButtonElement>("[data-project-shortcut]"),
  )

afterEach(() => cleanup())
beforeEach(() => {
  vi.clearAllMocks()
  successes.length = 0
  browseLands = true
  takenNames = []
  recordedAgents = {}
})

function renderOnFolderStep() {
  const view = render(<StandaloneAgentDialog />)
  fireEvent.click(screen.getByRole("button", { name: "Use an existing folder or project…" }))
  return view
}

const createButton = () =>
  screen.getByRole<HTMLButtonElement>("button", { name: "Create agent" })

// Click a shortcut and let the browse it started answer.
async function pick(row: HTMLButtonElement) {
  await act(async () => {
    fireEvent.click(row)
  })
}

describe("StandaloneAgentDialog project shortcuts", () => {
  it("renders the server's rows in the server's order and words", () => {
    seed(SHORTCUTS)
    renderOnFolderStep()
    const rows = shortcutRows()
    expect(rows.map((row) => row.dataset.projectShortcut)).toEqual([
      "p-site",
      "p-api",
    ])
    // The folder label is the server's, never derived from the path here.
    expect(rows[0].textContent).toContain("~/code/site")
    expect(rows[1].textContent).toContain("reason from the server")
    expect(screen.getByText("Caption from the server.")).toBeTruthy()
  })

  it("moves the explorer to a picked project's folder and targets it", async () => {
    seed(SHORTCUTS)
    renderOnFolderStep()
    await pick(shortcutRows()[0])
    expect(browseDir).toHaveBeenCalledWith("/home/u/code/site")
    expect(shortcutRows()[0].dataset.picked).toBe("")
    // The folder is now the target, exactly as the pinned row would make it.
    fireEvent.click(createButton())
    expect(createStandaloneAgent).toHaveBeenCalledWith("/home/u/code/site", "", "codex")
  })

  it("brings the name field into view once a folder is chosen, without taking focus", async () => {
    const scrolled: Element[] = []
    const original = Element.prototype.scrollIntoView
    Element.prototype.scrollIntoView = function (this: Element) {
      scrolled.push(this)
    }
    try {
      seed(SHORTCUTS)
      renderOnFolderStep()
      expect(scrolled).toEqual([])
      await pick(shortcutRows()[0])
      const nameBlock = document.querySelector("[data-standalone-name]")
      expect(nameBlock).not.toBeNull()
      expect(scrolled).toEqual([nameBlock])
      // The name field is revealed, not focused: on a phone, focus would
      // raise the keyboard.
      expect(nameBlock!.contains(document.activeElement)).toBe(false)
    } finally {
      Element.prototype.scrollIntoView = original
    }
  })

  it("reveals the name field again when its block changes size, and when the project list arrives late", async () => {
    const scrolled: Element[] = []
    const originalScroll = Element.prototype.scrollIntoView
    Element.prototype.scrollIntoView = function (this: Element) {
      scrolled.push(this)
    }
    // jsdom has no ResizeObserver; this one hands the test its callback.
    const observers: (() => void)[] = []
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(callback: () => void) {
          observers.push(callback)
        }
        observe() {}
        disconnect() {}
      },
    )
    try {
      // A folder is chosen in the explorer before the project list answers.
      seed(null)
      const view = renderOnFolderStep()
      fireEvent.click(screen.getByRole("button", { name: /Run an agent here/ }))
      expect(scrolled).toHaveLength(1)

      // The observer's opening report is not a change; a later one is.
      const report = observers[observers.length - 1]
      report()
      expect(scrolled).toHaveLength(1)
      report()
      expect(scrolled).toHaveLength(2)

      // The project list lands above the explorer and pushes the field down.
      seed(SHORTCUTS)
      view.rerender(<StandaloneAgentDialog />)
      expect(shortcutRows()).toHaveLength(2)
      expect(scrolled).toHaveLength(3)
    } finally {
      Element.prototype.scrollIntoView = originalScroll
      vi.unstubAllGlobals()
    }
  })

  it("targets nothing when the explorer never reached the project's folder", async () => {
    seed(SHORTCUTS)
    browseLands = false
    renderOnFolderStep()
    await pick(shortcutRows()[0])
    expect(browseDir).toHaveBeenCalledWith("/home/u/code/site")
    expect(createButton().disabled).toBe(true)
    expect(shortcutRows()[0].dataset.picked).toBeUndefined()
  })

  it("keeps the footer outside the part that scrolls", () => {
    seed(SHORTCUTS)
    renderOnFolderStep()
    const body = document.querySelector('[data-slot="modal-body"]')!
    expect(body.className).toContain("overflow-y-auto")
    expect(body.contains(createButton())).toBe(false)
    expect(body.contains(shortcutRows()[0])).toBe(true)
  })

  // The phone report this pins: Cancel and Create agent stacked as two
  // full-width rows, taking as much of the screen as the folder list.
  it("covers a phone's screen with Cancel and Create agent on one row", () => {
    vi.stubGlobal("innerWidth", 390)
    try {
      seed(SHORTCUTS)
      renderOnFolderStep()
      const popup = document.querySelector<HTMLElement>('[data-slot="dialog-content"]')!
      expect(popup.dataset.presentation).toBe("cover")
      const row = createButton().closest(".grid-cols-2")!
      expect(row.contains(screen.getByRole("button", { name: "Cancel" }))).toBe(true)
      expect(row.querySelector(".col-span-2")).toBeNull()
    } finally {
      vi.unstubAllGlobals()
    }
  })

  it("does not let a greyed-out row be picked", () => {
    seed(SHORTCUTS)
    renderOnFolderStep()
    const blocked = shortcutRows()[1]
    expect(blocked.disabled).toBe(true)
    fireEvent.click(blocked)
    expect(browseDir).not.toHaveBeenCalled()
    expect(createButton().disabled).toBe(true)
  })

  // The space the list will take is kept from the first frame, so the card
  // does not grow under the pointer when the list arrives.
  it("keeps the project list's space while the list is on its way", () => {
    seed(null)
    const view = renderOnFolderStep()
    const pending = document.querySelector("[data-project-shortcuts-pending]")
    // The rows' own height for as many rows as there are projects, which is
    // how many arrive.
    const room = pending?.querySelector<HTMLElement>("[style]")
    expect(room?.style.getPropertyValue("--rows")).toBe("2")
    expect(room?.className).toContain("h-[min(calc(var(--rows)*2.25rem),8.75rem)]")
    seed(SHORTCUTS)
    view.rerender(<StandaloneAgentDialog />)
    expect(document.querySelector("[data-project-shortcuts-pending]")).toBeNull()
    expect(shortcutRows()).toHaveLength(2)
  })

  // The app already knows there are none, so nothing is held for a list that
  // will never come and the card does not shrink once the answer arrives.
  it("holds no room while the list is on its way when there are no projects", () => {
    seed(null, 0)
    renderOnFolderStep()
    expect(document.querySelector("[data-project-shortcuts-pending]")).toBeNull()
    expect(screen.queryByText("Your projects")).toBeNull()
  })

  it("draws no list when there are no projects", () => {
    seed({ caption: "Caption from the server.", rows: [] })
    renderOnFolderStep()
    expect(shortcutRows()).toEqual([])
    expect(screen.queryByText("Your projects")).toBeNull()
    expect(screen.queryByText("Caption from the server.")).toBeNull()
  })
})

describe("StandaloneAgentDialog name field", () => {
  async function chooseFolder() {
    seed(SHORTCUTS)
    renderOnFolderStep()
    await pick(shortcutRows()[0])
    return screen.getByRole<HTMLInputElement>("textbox", { name: "Agent name" })
  }
  const description = (field: HTMLElement) =>
    (field.getAttribute("aria-describedby") ?? "")
      .split(" ")
      .map((id) => document.getElementById(id)?.textContent ?? "")
      .join(" ")

  // The default can be long, and a placeholder cut off at a phone's width
  // hides it, so the line under the field says it.
  it("says the name it falls back to under the field, not in its placeholder", async () => {
    const field = await chooseFolder()
    expect(field.placeholder).not.toContain("site")
    expect(description(field)).toContain("site")
  })

  it("says why a name is refused at the field, and to a screen reader", async () => {
    const field = await chooseFolder()
    fireEvent.change(field, { target: { value: "a..b" } })
    expect(field.getAttribute("aria-invalid")).toBe("true")
    expect(description(field)).toContain("That name is not one git accepts for a branch.")
    expect(createButton().disabled).toBe(true)
  })

  it("names the folder the agent runs in", async () => {
    await chooseFolder()
    const chip = screen.getByText("/home/u/code/site")
    expect(chip.parentElement!.textContent).toMatch(/runs in/i)
  })
})

describe("StandaloneAgentDialog name step", () => {
  // Let the generated name and the folder answers land.
  async function settle() {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 200))
    })
  }
  const nameField = () => screen.getByRole<HTMLInputElement>("textbox", { name: "Agent name" })

  it("creates the agent in a new folder with the provider chosen, starting on the default", async () => {
    seed(SHORTCUTS)
    render(<StandaloneAgentDialog />)
    await settle()
    const select = screen.getByRole("combobox", { name: "Provider" })
    expect(select.textContent).toContain("codex")
    fireEvent.click(select)
    const option = await screen.findByRole("option", { name: "opencode" })
    // base-ui commits a click only after a pointerdown on the same item.
    fireEvent.pointerDown(option, { pointerType: "mouse" })
    fireEvent.click(option)
    fireEvent.click(createButton())
    expect(createStandaloneAgentInNewFolder).toHaveBeenCalledWith("brave-otter", "opencode")
  })

  it("creates the agent in a chosen folder with the provider chosen", async () => {
    seed(SHORTCUTS)
    renderOnFolderStep()
    await pick(shortcutRows()[0])
    const select = screen.getByRole("combobox", { name: "Provider" })
    expect(select.textContent).toContain("codex")
    fireEvent.click(select)
    const option = await screen.findByRole("option", { name: "claude" })
    // base-ui commits a click only after a pointerdown on the same item.
    fireEvent.pointerDown(option, { pointerType: "mouse" })
    fireEvent.click(option)
    fireEvent.click(createButton())
    expect(createStandaloneAgent).toHaveBeenCalledWith("/home/u/code/site", "", "claude")
  })

  // The launcher's dropdown and the New agent picker's door say the first two
  // sentences; the dialog goes on to its two ways of picking the folder.
  it("opens by saying what a standalone agent is, as the menus do", async () => {
    seed(SHORTCUTS)
    render(<StandaloneAgentDialog />)
    await settle()
    expect(
      screen.getByText(
        "An agent that works right in a folder and edits the files there. No branch, no copy, no git needed. Name it and dux makes a new folder for it, or use a folder you already have.",
      ),
    ).toBeTruthy()
  })

  it("asks for a name, pre-filled with a generated one, and names the folder dux creates", async () => {
    seed(SHORTCUTS)
    render(<StandaloneAgentDialog />)
    await settle()
    expect(screen.getByRole("heading", { name: "New standalone agent" })).toBeTruthy()
    expect(nameField().value).toBe("brave-otter")
    const chip = screen.getByText("~/.config/dux/agents/brave-otter")
    expect(chip.parentElement!.textContent).toBe(
      "The agent runs in ~/.config/dux/agents/brave-otter. dux creates the folder.",
    )
    fireEvent.click(createButton())
    expect(createStandaloneAgentInNewFolder).toHaveBeenCalledWith("brave-otter", "codex")
    await vi.waitFor(() => expect(closeStandaloneAgentPicker).toHaveBeenCalled())
  })

  it("sends no provider when the app has none to start from, leaving it to the server", async () => {
    seed(SHORTCUTS)
    delete mockState.bootstrap!.global_default_provider
    render(<StandaloneAgentDialog />)
    await settle()
    fireEvent.click(createButton())
    expect(createStandaloneAgentInNewFolder).toHaveBeenCalledWith("brave-otter", undefined)
  })

  it("starts empty, generating nothing, when random names are off by default", async () => {
    seed(SHORTCUTS, 2, false)
    render(<StandaloneAgentDialog />)
    await settle()
    expect(nameField().value).toBe("")
    expect(agentName).not.toHaveBeenCalled()
    expect(createButton().disabled).toBe(true)
  })

  const randomizeBox = () => screen.getByRole("checkbox", { name: "Use randomized pet name" })

  it("shows the pet-name box checked when random names are on by default, and unchecked when off", async () => {
    seed(SHORTCUTS)
    const on = render(<StandaloneAgentDialog />)
    await settle()
    expect(randomizeBox().getAttribute("aria-checked")).toBe("true")
    on.unmount()
    seed(SHORTCUTS, 2, false)
    render(<StandaloneAgentDialog />)
    await settle()
    expect(randomizeBox().getAttribute("aria-checked")).toBe("false")
  })

  it("fills a fresh pet name when the box is ticked, and clears it again when unticked", async () => {
    seed(SHORTCUTS, 2, false)
    render(<StandaloneAgentDialog />)
    await settle()
    fireEvent.click(randomizeBox())
    await settle()
    expect(nameField().value).toBe("brave-otter")
    fireEvent.click(randomizeBox())
    expect(nameField().value).toBe("")
  })

  it("leaves a name the user typed when the box is unticked", async () => {
    seed(SHORTCUTS)
    render(<StandaloneAgentDialog />)
    await settle()
    fireEvent.change(nameField(), { target: { value: "my-notes" } })
    fireEvent.click(randomizeBox())
    expect(nameField().value).toBe("my-notes")
  })

  it("follows the typed name in the folder it names", async () => {
    seed(SHORTCUTS)
    render(<StandaloneAgentDialog />)
    await settle()
    fireEvent.change(nameField(), { target: { value: "team/notes" } })
    expect(screen.getByText("~/.config/dux/agents/team-notes")).toBeTruthy()
  })

  it("disables Create agent for an empty name, and says why", async () => {
    seed(SHORTCUTS)
    render(<StandaloneAgentDialog />)
    await settle()
    fireEvent.change(nameField(), { target: { value: "" } })
    expect(createButton().disabled).toBe(true)
    fireEvent.click(createButton())
    expect(createStandaloneAgentInNewFolder).not.toHaveBeenCalled()
  })

  it("refuses a name whose folder is already there", async () => {
    takenNames = ["taken"]
    seed(SHORTCUTS)
    render(<StandaloneAgentDialog />)
    await settle()
    fireEvent.change(nameField(), { target: { value: "taken" } })
    await settle()
    expect(
      screen.getByText("A folder with that name is already there. Pick another name."),
    ).toBeTruthy()
    expect(createButton().disabled).toBe(true)
  })

  it("names the agent already recorded at the name's folder", async () => {
    recordedAgents = { otter: "old-otter" }
    seed(SHORTCUTS)
    render(<StandaloneAgentDialog />)
    await settle()
    fireEvent.change(nameField(), { target: { value: "otter" } })
    await settle()
    const agent = screen.getByText("old-otter")
    expect(agent.parentElement!.textContent).toBe(
      "Agent old-otter already has that folder. Pick another name.",
    )
    expect(createButton().disabled).toBe(true)
  })

  it("refuses a name git would not take", async () => {
    seed(SHORTCUTS)
    render(<StandaloneAgentDialog />)
    await settle()
    fireEvent.change(nameField(), { target: { value: "a..b" } })
    expect(nameField().getAttribute("aria-invalid")).toBe("true")
    expect(createButton().disabled).toBe(true)
  })

  it("leads to the existing-folder picker and back, keeping the name", async () => {
    seed(SHORTCUTS)
    render(<StandaloneAgentDialog />)
    await settle()
    fireEvent.change(nameField(), { target: { value: "kept-name" } })
    const useExisting = screen.getByRole("button", { name: "Use an existing folder or project…" })
    // It leads on within the dialog, so it is an outlined button, never a link.
    expect(useExisting.className.split(" ")).not.toContain("underline")
    expect(useExisting.className.split(" ")).toContain("border-border")
    fireEvent.click(useExisting)
    expect(screen.getByRole("heading", { name: "Use an existing folder or project" })).toBeTruthy()
    expect(shortcutRows()).toHaveLength(2)
    fireEvent.click(screen.getByRole("button", { name: /New standalone agent/ }))
    expect(nameField().value).toBe("kept-name")
  })

  it("loads Create agent until dux answers, keeps dux's refusal and the name, and closes once dux took it", async () => {
    seed(SHORTCUTS)
    render(<StandaloneAgentDialog />)
    await settle()
    await walkConfirmAnswers({
      confirm: "Create agent",
      send: createStandaloneAgentInNewFolder,
      closed: closeStandaloneAgentPicker,
      kept: () => expect(nameField().value).toBe("brave-otter"),
    })
  })
})

// While dux has the create, the dialog stays on what was sent; the way out stays,
// and a create dux took after the person left is confirmed in a notice.
describe("StandaloneAgentDialog while dux has the create", () => {
  const MADE = ["dux created the agent ", nameChip("brave-otter"), "."]
  const REFUSED: ConfirmAnswer = { kind: "refused", message: "dux refused it.", notice: "error" }
  const UNANSWERED: ConfirmAnswer = { kind: "unanswered", later: new Promise(() => {}) }
  // Let the generated name and the folder answers land.
  async function settle() {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 200))
    })
  }

  async function leaveAndTake(rerender: (ui: React.ReactElement) => void, held: ReturnType<typeof deferred<ConfirmAnswer>>) {
    expect(screen.getByRole("button", { name: "Cancel" }).hasAttribute("disabled")).toBe(false)
    mockState = { ...mockState, standaloneAgentPickerOpen: false }
    rerender(<StandaloneAgentDialog />)
    await act(async () => held.resolve({ kind: "went", made: MADE }))
    expect(successes).toEqual(["dux created the agent brave-otter."])
  }

  it("keeps the name step", async () => {
    seed(SHORTCUTS)
    const { rerender } = render(<StandaloneAgentDialog />)
    await settle()
    const held = deferred<ConfirmAnswer>()
    createStandaloneAgentInNewFolder.mockReturnValueOnce(held.promise)
    fireEvent.click(createButton())
    // A browser sends no press to a control that is unavailable.
    expect(
      screen.getByRole("button", { name: "Use an existing folder or project…" }).matches(":disabled"),
    ).toBe(true)
    expect(screen.getByRole("textbox", { name: "Agent name" }).matches(":disabled")).toBe(true)
    await leaveAndTake(rerender, held)
  })

  it("keeps the folder step and its folder", async () => {
    seed(SHORTCUTS)
    const { rerender } = renderOnFolderStep()
    await pick(shortcutRows()[0])
    const held = deferred<ConfirmAnswer>()
    createStandaloneAgent.mockReturnValueOnce(held.promise)
    fireEvent.click(createButton())
    fireEvent.click(screen.getByRole("button", { name: /New standalone agent/ }))
    expect(screen.getByRole("heading", { name: "Use an existing folder or project" })).toBeTruthy()
    for (const row of shortcutRows()) expect(row.matches(":disabled")).toBe(true)
    await leaveAndTake(rerender, held)
  })

  it("leaves the pet-name box and the name as they were when the box is pressed", async () => {
    seed(SHORTCUTS)
    render(<StandaloneAgentDialog />)
    await settle()
    createStandaloneAgentInNewFolder.mockReturnValueOnce(deferred<ConfirmAnswer>().promise)
    fireEvent.click(createButton())
    const box = screen.getByRole("checkbox", { name: "Use randomized pet name" })
    fireEvent.click(box)
    expect(box.getAttribute("aria-checked")).toBe("true")
    expect(screen.getByRole<HTMLInputElement>("textbox", { name: "Agent name" }).value).toBe("brave-otter")
  })

  it.each([
    ["the name step", async () => {
      render(<StandaloneAgentDialog />)
      await settle()
      createStandaloneAgentInNewFolder.mockReturnValueOnce(deferred<ConfirmAnswer>().promise)
    }],
    ["the folder step", async () => {
      renderOnFolderStep()
      await pick(shortcutRows()[0])
      createStandaloneAgent.mockReturnValueOnce(deferred<ConfirmAnswer>().promise)
    }],
  ] as const)("opens no provider list on %s, by pointer or by keyboard, while dux has the create", async (_, show) => {
    seed(SHORTCUTS)
    await show()
    fireEvent.click(createButton())
    const select = screen.getByRole("combobox", { name: "Provider" })
    fireEvent.pointerDown(select, { pointerType: "mouse" })
    fireEvent.mouseDown(select)
    fireEvent.click(select)
    fireEvent.keyDown(select, { key: "ArrowDown" })
    fireEvent.keyDown(select, { key: "Enter" })
    fireEvent.keyDown(select, { key: " " })
    await act(async () => {})
    expect(screen.queryAllByRole("option")).toEqual([])
    expect(select.textContent).toContain("codex")
  })

  it("closes on dux's late answer that it made the agent when the person changed nothing after the app stopped waiting", async () => {
    seed(SHORTCUTS)
    render(<StandaloneAgentDialog />)
    await settle()
    await walkLateMade({
      confirm: "Create agent",
      send: createStandaloneAgentInNewFolder,
      closed: closeStandaloneAgentPicker,
    })
  })

  it("stays as the person left it on dux's late answer that it made the agent when they typed another name", async () => {
    seed(SHORTCUTS)
    render(<StandaloneAgentDialog />)
    await settle()
    const name = screen.getByRole<HTMLInputElement>("textbox", { name: "Agent name" })
    await walkLateMade({
      confirm: "Create agent",
      send: createStandaloneAgentInNewFolder,
      closed: closeStandaloneAgentPicker,
      change: () => fireEvent.change(name, { target: { value: "calm-heron" } }),
    })
    expect(name.value).toBe("calm-heron")
  })

  it("closes the folder step on dux's late answer that it made the agent when the person changed nothing after the app stopped waiting", async () => {
    seed(SHORTCUTS)
    renderOnFolderStep()
    await pick(shortcutRows()[0])
    await walkLateMade({
      confirm: "Create agent",
      send: createStandaloneAgent,
      closed: closeStandaloneAgentPicker,
    })
  })

  it("keeps the folder step as the person left it on dux's late answer that it made the agent when they typed a name", async () => {
    seed(SHORTCUTS)
    renderOnFolderStep()
    await pick(shortcutRows()[0])
    await walkLateMade({
      confirm: "Create agent",
      send: createStandaloneAgent,
      closed: closeStandaloneAgentPicker,
      change: () =>
        fireEvent.change(screen.getByRole("textbox", { name: "Agent name" }), {
          target: { value: "site-helper" },
        }),
    })
    expect(screen.getByRole<HTMLInputElement>("textbox", { name: "Agent name" }).value).toBe("site-helper")
  })

  it("keeps the folder step as the person left it on dux's late answer that it made the agent when they picked another folder alone", async () => {
    seed({
      ...SHORTCUTS,
      rows: SHORTCUTS.rows.map((row) => ({ ...row, state: "available", reason: null })),
    })
    renderOnFolderStep()
    await pick(shortcutRows()[0])
    await walkLateMade({
      confirm: "Create agent",
      send: createStandaloneAgent,
      closed: closeStandaloneAgentPicker,
      change: () => pick(shortcutRows()[1]),
    })
    expect(shortcutRows()[1].dataset.picked).toBe("")
  })

  it.each([
    ["the name step", async () => {
      render(<StandaloneAgentDialog />)
      await settle()
      return createStandaloneAgentInNewFolder
    }],
    ["the folder step", async () => {
      renderOnFolderStep()
      await pick(shortcutRows()[0])
      return createStandaloneAgent
    }],
  ] as const)(
    "keeps %s as the person left it on dux's late answer that it made the agent when they picked another provider alone",
    async (_, show) => {
      seed(SHORTCUTS)
      const send = await show()
      await walkLateMade({
        confirm: "Create agent",
        send,
        closed: closeStandaloneAgentPicker,
        change: async () => {
          fireEvent.click(screen.getByRole("combobox", { name: "Provider" }))
          const option = await screen.findByRole("option", { name: "opencode" })
          // base-ui commits a click only after a pointerdown on the same item.
          fireEvent.pointerDown(option, { pointerType: "mouse" })
          fireEvent.click(option)
          await vi.waitFor(() =>
            expect(screen.getByRole("combobox", { name: "Provider" }).textContent).toContain("opencode"),
          )
        },
      })
    },
  )

  it("draws the name step's way to an existing folder as unavailable, and it leads nowhere", async () => {
    seed(SHORTCUTS)
    render(<StandaloneAgentDialog />)
    await settle()
    const useExisting = screen.getByRole("button", { name: "Use an existing folder or project…" })
    expect(useExisting.matches(":disabled")).toBe(false)
    createStandaloneAgentInNewFolder.mockReturnValueOnce(deferred<ConfirmAnswer>().promise)
    fireEvent.click(createButton())
    expect(useExisting.matches(":disabled")).toBe(true)
    fireEvent.click(useExisting)
    expect(screen.getByRole("heading", { name: "New standalone agent" })).toBeTruthy()
  })

  it.each([
    ["the name step", "dux refuses it", async () => {
      render(<StandaloneAgentDialog />)
      await settle()
      return createStandaloneAgentInNewFolder
    }, REFUSED],
    ["the name step", "the app stops waiting", async () => {
      render(<StandaloneAgentDialog />)
      await settle()
      return createStandaloneAgentInNewFolder
    }, UNANSWERED],
    ["the folder step", "dux refuses it", async () => {
      renderOnFolderStep()
      await pick(shortcutRows()[0])
      return createStandaloneAgent
    }, REFUSED],
    ["the folder step", "the app stops waiting", async () => {
      renderOnFolderStep()
      await pick(shortcutRows()[0])
      return createStandaloneAgent
    }, UNANSWERED],
  ] as const)("puts the caret back in the name on %s when %s", async (_step, _when, show, answer) => {
    seed(SHORTCUTS)
    const send = await show()
    await walkFocusBack({
      field: () => screen.getByRole("textbox", { name: "Agent name" }),
      send,
      answer,
    })
  })

  it("draws the folder step's Back as unavailable", async () => {
    seed(SHORTCUTS)
    renderOnFolderStep()
    await pick(shortcutRows()[0])
    const back = screen.getByRole("button", { name: /New standalone agent/ })
    expect(back.getAttribute("aria-disabled")).not.toBe("true")
    createStandaloneAgent.mockReturnValueOnce(deferred<ConfirmAnswer>().promise)
    fireEvent.click(createButton())
    expect(back.getAttribute("aria-disabled")).toBe("true")
  })
})

describe("StandaloneAgentDialog existing-folder step", () => {
  it("loads Create agent until dux answers, keeps dux's refusal and the folder, and closes once dux took it", async () => {
    seed(SHORTCUTS)
    renderOnFolderStep()
    await pick(shortcutRows()[0])
    await walkConfirmAnswers({
      confirm: "Create agent",
      send: createStandaloneAgent,
      closed: closeStandaloneAgentPicker,
      kept: () => expect(createStandaloneAgent).toHaveBeenLastCalledWith("/home/u/code/site", "", "codex"),
    })
  })
})
