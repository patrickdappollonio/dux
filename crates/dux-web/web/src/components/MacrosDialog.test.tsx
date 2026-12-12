// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react"

import type { DragEndEvent } from "@dnd-kit/core"
import type { DuxState } from "@/lib/store"
import type { EditedMacro, MacrosEdit } from "@/lib/macros"
import type { MacroView } from "@/lib/types"
import { chip } from "@/lib/prose"
import { installBootStubsAndMatchMedia } from "@/test/bootStubs"

// dnd-kit cannot run a real drag under jsdom (it measures rects), so
// DndContext is a passthrough that captures `onDragEnd`, and the tests end a
// drag by calling it, as FlatAgentList.test.tsx does.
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
  useSortable: () => ({
    attributes: {},
    listeners: {},
    setNodeRef: () => {},
    transform: null,
    transition: undefined,
    isDragging: false,
  }),
}))

let phone = false
vi.mock("@/hooks/use-mobile", () => ({
  MOBILE_BREAKPOINT: 768,
  isMobileViewport: () => phone,
  useIsMobile: () => phone,
}))

const saveMacrosMock = vi.fn<(edit: MacrosEdit) => void>()
const closeMacrosDialogMock = vi.fn<() => void>()
const setAsideMock = vi.fn<(edit: MacrosEdit, changes: number) => void>()
const reloadMacrosDraftMock = vi.fn<() => Promise<void>>()
const dismissMacrosConflictMock = vi.fn<() => void>()
let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    closeMacrosDialog: () => closeMacrosDialogMock(),
    saveMacros: (edit: MacrosEdit) => saveMacrosMock(edit),
    setAsideMacrosDraft: (edit: MacrosEdit, changes: number) => setAsideMock(edit, changes),
    reloadMacrosDraft: () => reloadMacrosDraftMock(),
    dismissMacrosConflict: () => dismissMacrosConflictMock(),
  }
})

// The store touches localStorage/fetch at import time; stub the browser
// globals BEFORE the module graph evaluates.
installBootStubsAndMatchMedia()
const { MacrosDialog } = await import("./MacrosDialog")
const { listDetailDragId } = await import("./listDetailState")
const { openModals } = await import("@/lib/modalHistory")

const seedMacros: MacroView[] = [
  { name: "Review", text: "review this", surface: "agent" },
  { name: "Build", text: "cargo build", surface: "terminal" },
  { name: "Deploy", text: "deploy it", surface: "both" },
]

// The dialog's state in the store: `macros` saved at "v1", and `draft` the
// edits it opens on, each naming the saved macro it started as (`origin`),
// by default the saved list unchanged.
function seed(
  macros: MacroView[],
  {
    conflict = null,
    draft = macros.map((m, origin) => ({ ...m, origin })),
    select = null,
  }: { conflict?: string | null; draft?: EditedMacro[] | null; select?: number | null } = {},
) {
  mockState = {
    macrosDialogOpen: true,
    macrosDraft:
      draft === null ? null : { macros: draft, baseline: macros, version: "v1", selected: select },
    macrosConflict: conflict,
    macrosDraftEpoch: 0,
    bootstrap: { macros, macros_version: "v1" },
  } as unknown as DuxState
}

function listedNames(): string[] {
  return screen
    .getAllByRole("row")
    .map((row) => row.querySelector(".font-medium")?.textContent ?? "(missing)")
}

function row(name: string): HTMLElement {
  const found = screen
    .getAllByRole("row")
    .find((r) => r.querySelector(".font-medium")?.textContent === name)
  if (!found) throw new Error(`no row ${name}`)
  return found
}

async function endDrag(activeKey: number, overKey: number | null) {
  const handler = dragEndHandlers.at(-1)
  expect(handler).toBeDefined()
  await act(async () => {
    handler!({
      active: { id: listDetailDragId(activeKey) },
      over: overKey === null ? null : { id: listDetailDragId(overKey) },
    } as DragEndEvent)
  })
}

// The row's cell that names the entry: where a click or a drag lands.
function entry(name: string): HTMLElement {
  return row(name).querySelector<HTMLElement>('[role="gridcell"]')!
}

async function click(el: HTMLElement) {
  await act(async () => {
    fireEvent.click(el)
  })
}

async function typeInto(label: string, value: string) {
  await act(async () => {
    fireEvent.change(screen.getByLabelText(label), { target: { value } })
  })
}

async function menuPick(item: string) {
  const selected = screen
    .getAllByRole("row")
    .find((r) => r.getAttribute("aria-selected") === "true")
  if (!selected) throw new Error("no selected macro")
  const trigger = screen
    .getAllByRole("button", { name: /^Actions for / })
    .find((button) => button.closest('[role="row"]') === selected)
  if (!trigger) throw new Error("no menu for the selected macro")
  await click(trigger)
  await click(await screen.findByRole("menuitem", { name: item }))
}

async function deleteSelected() {
  await menuPick("Delete…")
  const confirm = await screen.findByRole("dialog", { name: "Delete this macro?" })
  await click(within(confirm).getByRole("button", { name: "Delete" }))
}

// The browser's Back: the store closes the newest modal holding an entry.
async function back() {
  await act(async () => {
    openModals().at(-1)!.close()
  })
  await settle()
}

// A browser moves the focus of a control that turns disabled to the page and
// tells no one; jsdom keeps it there. Dropped before the save disables it.
function dropFocusAsDisablingDoes(el: HTMLElement) {
  const unheard = (event: Event) => event.stopImmediatePropagation()
  for (const type of ["blur", "focusout"]) window.addEventListener(type, unheard, true)
  el.blur()
  for (const type of ["blur", "focusout"]) window.removeEventListener(type, unheard, true)
}

// Lets base-ui's focus moves and close transitions land.
async function settle() {
  await act(() => new Promise((resolve) => setTimeout(resolve, 20)))
}

async function press(el: HTMLElement, key: string) {
  await act(async () => {
    fireEvent.keyDown(el, { key })
  })
}

function save(): HTMLElement {
  return screen.getByRole("button", { name: /^Save/ })
}

beforeEach(() => {
  installBootStubsAndMatchMedia()
  phone = false
  dragEndHandlers.length = 0
  saveMacrosMock.mockReset()
  closeMacrosDialogMock.mockReset()
  setAsideMock.mockReset()
  reloadMacrosDraftMock.mockReset()
  reloadMacrosDraftMock.mockResolvedValue(undefined)
  dismissMacrosConflictMock.mockReset()
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe("MacrosDialog writes nothing before Save", () => {
  it("a drag after an unsaved delete writes nothing", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)

    await click(entry("Deploy"))
    await deleteSelected()
    await endDrag(0, 1)

    expect(saveMacrosMock).not.toHaveBeenCalled()
    expect(listedNames()).toEqual(["Build", "Review"])
  })

  it("a drag after an unsaved edit writes nothing", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)

    await typeInto("Text", "review this twice")
    await endDrag(2, 0)

    expect(saveMacrosMock).not.toHaveBeenCalled()
    expect(listedNames()).toEqual(["Deploy", "Review", "Build"])
  })

  it("Save sends every edit, delete, addition and the order in one request, with the version it read", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)

    await typeInto("Text", "review this twice")
    await click(entry("Build"))
    await deleteSelected()
    await click(screen.getByRole("button", { name: "New" }))
    await typeInto("Name", "Ship")
    await typeInto("Text", "ship it")
    await endDrag(2, 0)
    expect(saveMacrosMock).not.toHaveBeenCalled()

    await click(save())

    expect(saveMacrosMock).toHaveBeenCalledTimes(1)
    const sent = saveMacrosMock.mock.calls[0][0]
    expect(sent.macros.map(({ name, text, surface }) => ({ name, text, surface }))).toEqual([
      { name: "Deploy", text: "deploy it", surface: "both" },
      { name: "Review", text: "review this twice", surface: "agent" },
      { name: "Ship", text: "ship it", surface: "agent" },
    ])
    expect(sent.version).toBe("v1")
  })

  it("waits in place for dux: Save loads and sends once, nothing but the way out changes, and dux's reason stays with the edits", async () => {
    seed(seedMacros)
    const { rerender } = render(<MacrosDialog />)
    await typeInto("Text", "review this twice")
    await click(save())
    expect(saveMacrosMock).toHaveBeenCalledTimes(1)
    expect(closeMacrosDialogMock).not.toHaveBeenCalled()

    mockState = { ...mockState, macrosSaving: true } as DuxState
    rerender(<MacrosDialog />)
    expect(save().getAttribute("aria-busy")).toBe("true")
    await click(save())
    expect(saveMacrosMock).toHaveBeenCalledTimes(1)
    const text = screen.getByRole("textbox", { name: "Text" }) as HTMLTextAreaElement
    expect(text.disabled).toBe(true)
    expect((screen.getByRole("textbox", { name: "Name" }) as HTMLInputElement).disabled).toBe(true)
    const shownOn = screen.getByRole("radiogroup", { name: "Shown on" })
    await click(within(shownOn).getByRole("radio", { name: "Both" }))
    expect(within(shownOn).getByRole("radio", { checked: true }).textContent).toBe("Agent")
    await press(text, "Escape")
    await click(screen.getByRole("button", { name: "Cancel" }))
    expect(closeMacrosDialogMock).not.toHaveBeenCalled()

    mockState = {
      ...mockState,
      macrosSaving: false,
      macrosRefusal: ["dux could not write ", chip("config.toml"), "."],
    } as DuxState
    rerender(<MacrosDialog />)
    const said = screen
      .getAllByRole("alert")
      .filter((el) => el.textContent === "dux could not write config.toml.")
    expect(said).toHaveLength(1)
    expect(said[0].querySelector("code")?.textContent).toBe("config.toml")
    expect(text.value).toBe("review this twice")
    expect(text.disabled).toBe(false)
    expect(save().getAttribute("aria-busy")).toBeNull()
    expect(closeMacrosDialogMock).not.toHaveBeenCalled()
  })

  it("puts focus back on the field that had it when dux refuses the save", async () => {
    seed(seedMacros)
    const { rerender } = render(<MacrosDialog />)
    await typeInto("Text", "review this twice")
    const text = screen.getByRole("textbox", { name: "Text" })
    text.focus()
    await click(save())
    dropFocusAsDisablingDoes(text)
    mockState = { ...mockState, macrosSaving: true } as DuxState
    rerender(<MacrosDialog />)
    expect(text).toHaveProperty("disabled", true)
    expect(document.activeElement).toBe(document.body)
    mockState = { ...mockState, macrosSaving: false, macrosRefusal: "macros rejected" } as DuxState
    rerender(<MacrosDialog />)
    await waitFor(() => expect(document.activeElement).toBe(text))
  })

  it("stays, with dux's reason and the edits, when dux refuses a save Back was pressed during", async () => {
    seed(seedMacros)
    const { rerender } = render(<MacrosDialog />)
    await typeInto("Text", "review this twice")
    await click(save())
    mockState = { ...mockState, macrosSaving: true } as DuxState
    rerender(<MacrosDialog />)
    await back()
    mockState = { ...mockState, macrosSaving: false, macrosRefusal: "macros rejected" } as DuxState
    rerender(<MacrosDialog />)
    await settle()
    expect(setAsideMock).not.toHaveBeenCalled()
    expect(closeMacrosDialogMock).not.toHaveBeenCalled()
    expect(screen.getByRole("dialog", { name: "Macros" })).toBeTruthy()
    expect(screen.getByText("macros rejected")).toBeTruthy()
    expect(screen.getByRole("textbox", { name: "Text" })).toHaveProperty("value", "review this twice")
  })

  it("offers Close while saving once the save has been out for five seconds, and it closes the dialog", () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] })
    try {
      seed(seedMacros)
      mockState = { ...mockState, macrosSaving: true } as DuxState
      render(<MacrosDialog />)
      act(() => vi.advanceTimersByTime(4900))
      expect(screen.queryByRole("button", { name: "Close while saving" })).toBeNull()
      act(() => vi.advanceTimersByTime(100))
      fireEvent.click(screen.getByRole("button", { name: "Close while saving" }))
      expect(closeMacrosDialogMock).toHaveBeenCalledTimes(1)
      expect(setAsideMock).not.toHaveBeenCalled()
    } finally {
      vi.useRealTimers()
    }
  })

  it("counts the unsaved changes and marks each changed macro", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    expect(screen.queryByText(/unsaved change/)).toBeNull()
    expect(save()).toHaveProperty("disabled", true)

    await click(entry("Build"))
    await typeInto("Name", "Build all")
    expect(screen.getByText("1 unsaved change")).toBeTruthy()
    expect(within(row("Build all")).getByText("Unsaved changes:")).toBeTruthy()
    expect(within(row("Review")).queryByText("Unsaved changes:")).toBeNull()

    // A reorder is one change for the list, and marks no row.
    await endDrag(2, 0)
    expect(screen.getByText("2 unsaved changes")).toBeTruthy()
    expect(within(row("Deploy")).queryByText("Unsaved changes:")).toBeNull()

    // Undoing the edit by hand takes its change away again.
    await typeInto("Name", "Build")
    expect(screen.getByText("1 unsaved change")).toBeTruthy()
  })
})

describe("MacrosDialog reopened on edits it did not save", () => {
  it("counts a renamed macro as one change, with its dot", () => {
    seed(seedMacros, {
      draft: [
        { name: "Review2", text: "review this", surface: "agent", origin: 0 },
        { name: "Build", text: "cargo build", surface: "terminal", origin: 1 },
        { name: "Deploy", text: "deploy it", surface: "both", origin: 2 },
      ],
    })
    render(<MacrosDialog />)
    expect(screen.getByText("1 unsaved change")).toBeTruthy()
    expect(within(row("Review2")).getByText("Unsaved changes:")).toBeTruthy()
  })
})

describe("MacrosDialog closing", () => {
  it("closes at once with nothing to lose", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    await click(screen.getByRole("button", { name: "Cancel" }))
    expect(closeMacrosDialogMock).toHaveBeenCalledTimes(1)
  })

  it("asks before Cancel drops unsaved changes, and Keep editing keeps them", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    await typeInto("Text", "changed")

    await click(screen.getByRole("button", { name: "Cancel" }))
    const ask = await screen.findByRole("dialog", { name: "Discard unsaved changes?" })
    expect(closeMacrosDialogMock).not.toHaveBeenCalled()
    const keep = within(ask).getByRole("button", { name: "Keep editing" })
    await waitFor(() => expect(document.activeElement).toBe(keep))

    await click(keep)
    expect(closeMacrosDialogMock).not.toHaveBeenCalled()
    expect(screen.getByLabelText("Text")).toHaveProperty("value", "changed")

    await click(screen.getByRole("button", { name: "Cancel" }))
    const again = await screen.findByRole("dialog", { name: "Discard unsaved changes?" })
    await click(within(again).getByRole("button", { name: "Discard changes" }))
    expect(closeMacrosDialogMock).toHaveBeenCalledTimes(1)
    expect(saveMacrosMock).not.toHaveBeenCalled()
  })

  it("asks before Escape drops unsaved changes", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    await typeInto("Text", "changed")

    await act(async () => {
      fireEvent.keyDown(screen.getByLabelText("Text"), { key: "Escape" })
    })
    expect(await screen.findByRole("dialog", { name: "Discard unsaved changes?" })).toBeTruthy()
    expect(closeMacrosDialogMock).not.toHaveBeenCalled()
  })

  it.each([false, true])(
    "hands focus back to where it was when the discard confirm closes (phone: %s)",
    async (onPhone) => {
      phone = onPhone
      seed(seedMacros, { select: 0 })
      render(<MacrosDialog />)
      await typeInto("Text", "changed")
      const text = screen.getByLabelText("Text")
      text.focus()

      await press(text, "Escape")
      const ask = await screen.findByRole("dialog", { name: "Discard unsaved changes?" })
      await press(ask, "Escape")
      await settle()
      expect(document.activeElement).toBe(text)

      const cancel = screen.getAllByRole("button", { name: "Cancel" }).at(-1)!
      cancel.focus()
      await click(cancel)
      const again = await screen.findByRole("dialog", { name: "Discard unsaved changes?" })
      await click(within(again).getByRole("button", { name: "Keep editing" }))
      await settle()
      // Where the person was typing, not the Cancel that raised the question.
      expect(document.activeElement).toBe(text)
    },
  )

  it("sets unsaved changes aside on Back, which cannot stop to ask", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    await typeInto("Text", "changed")

    await act(async () => {
      openModals().at(-1)!.close()
    })
    expect(setAsideMock).toHaveBeenCalledWith(
      {
        macros: [
          { name: "Review", text: "changed", surface: "agent", origin: 0 },
          { name: "Build", text: "cargo build", surface: "terminal", origin: 1 },
          { name: "Deploy", text: "deploy it", surface: "both", origin: 2 },
        ],
        baseline: seedMacros,
        version: "v1",
        selected: 0,
      },
      1,
    )
    expect(closeMacrosDialogMock).not.toHaveBeenCalled()
  })
})

describe("MacrosDialog editor", () => {
  it("opens on the macro edits set aside were left on", () => {
    seed(seedMacros, { select: 2 })
    render(<MacrosDialog />)
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "Deploy")
    expect(row("Deploy").getAttribute("aria-selected")).toBe("true")
  })

  it("names each field by its label, reads its help with it, and a press on a label reaches its control", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    const name = screen.getByRole("textbox", { name: "Name" })
    const shownOn = screen.getByRole("radiogroup", { name: "Shown on" })
    const text = screen.getByRole("textbox", { name: "Text" })
    const said = (el: HTMLElement) =>
      (el.getAttribute("aria-describedby") ?? "")
        .split(/\s+/)
        .filter(Boolean)
        .map((id) => document.getElementById(id)?.textContent)
    expect(said(shownOn)).toEqual(["Only shown when the agent pane is focused."])
    expect(said(text)).toEqual([
      "Each new line is sent as Alt+Enter, so the macro arrives as one prompt; you press Enter to send it.",
    ])
    expect((screen.getByText("Name") as HTMLLabelElement).control).toBe(name)
    expect((screen.getByText("Text") as HTMLLabelElement).control).toBe(text)
    // The modal puts focus where it opens first, so the press comes after that.
    await waitFor(() => expect(document.activeElement).not.toBe(document.body))
    await click(screen.getByText("Shown on"))
    expect(document.activeElement).toBe(within(shownOn).getByRole("radio", { checked: true }))
  })

  it("offers where a macro is shown as one choice of three, says what it means, and a press changes it", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    const shownOn = screen.getByRole("radiogroup", { name: "Shown on" })
    expect(within(shownOn).getByRole("radio", { checked: true }).textContent).toBe("Agent")
    expect(screen.getByText("Only shown when the agent pane is focused.")).toBeTruthy()
    await click(within(shownOn).getByRole("radio", { name: "Both" }))
    expect(within(row("Review")).getByText("Both")).toBeTruthy()
    expect(screen.getByText("Shown on both surfaces.")).toBeTruthy()
  })

  it("Delete asks in its own dialog with Cancel focused and the name as a chip", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    await menuPick("Delete…")
    const confirm = await screen.findByRole("dialog", { name: "Delete this macro?" })
    const cancel = within(confirm).getByRole("button", { name: "Cancel" })
    await waitFor(() => expect(document.activeElement).toBe(cancel))
    expect(within(confirm).getByText("Review").getAttribute("data-slot")).toBe("inline-code")

    await click(cancel)
    expect(listedNames()).toEqual(["Review", "Build", "Deploy"])
  })

  it("puts focus on the neighbouring macro after a delete, and on New macro after the last one", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    await click(entry("Build"))
    await deleteSelected()
    await settle()
    expect(document.activeElement).toBe(row("Deploy"))

    seed([{ name: "Review", text: "review this", surface: "agent" }])
    cleanup()
    render(<MacrosDialog />)
    await deleteSelected()
    await settle()
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "New macro" }))
  })

  it("Duplicate adds an unsaved copy after the macro, and Move to top moves it", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    await click(entry("Build"))
    await menuPick("Duplicate")
    expect(listedNames()).toEqual(["Review", "Build", "Build copy", "Deploy"])
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "Build copy")

    await menuPick("Move to top")
    expect(listedNames()).toEqual(["Build copy", "Review", "Build", "Deploy"])
  })

  it("puts each macro's menu on its row without selecting it, and runs the item on that row", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    // Review is selected when the dialog opens.
    await click(screen.getByRole("button", { name: "Actions for Build" }))
    const items = screen.getAllByRole("menuitem").map((item) => item.textContent)
    expect(items).toEqual(["Duplicate", "Move to top", "Delete…"])
    expect(
      [...document.querySelectorAll('[data-slot="dropdown-menu-label"]')].map(
        (label) => label.textContent,
      ),
    ).toEqual(["Macro", "Remove"])
    expect(row("Build").getAttribute("aria-selected")).toBe("false")
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "Review")

    await click(screen.getByRole("menuitem", { name: "Duplicate" }))
    expect(listedNames()).toEqual(["Review", "Build", "Build copy", "Deploy"])
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "Build copy")
  })

  it("deletes the macro whose row menu was used, not the one selected", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    await click(screen.getByRole("button", { name: "Actions for Build" }))
    await click(await screen.findByRole("menuitem", { name: "Delete…" }))

    const confirm = await screen.findByRole("dialog", { name: "Delete this macro?" })
    expect(within(confirm).getByText("Build").getAttribute("data-slot")).toBe("inline-code")
    await click(within(confirm).getByRole("button", { name: "Delete" }))
    await settle()

    expect(listedNames()).toEqual(["Review", "Deploy"])
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "Review")
  })

  it("returns focus to the row's menu button, or the bottom bar's Delete…, each time a confirmation it opened is cancelled", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    const trigger = screen.getByRole("button", { name: "Actions for Build" })
    for (let round = 0; round < 2; round += 1) {
      trigger.focus()
      await click(trigger)
      await click(await screen.findByRole("menuitem", { name: "Delete…" }))
      const confirm = await screen.findByRole("dialog", { name: "Delete this macro?" })
      const cancel = within(confirm).getByRole("button", { name: "Cancel" })
      await waitFor(() => expect(document.activeElement).toBe(cancel))
      await click(cancel)
      await settle()
      expect(document.activeElement).toBe(trigger)

      // A press that does not focus the button it lands on, as Safari's does.
      const footer = document.querySelector('[data-slot="modal-footer"]') as HTMLElement
      const deleteButton = within(footer).getByRole("button", { name: "Delete…" })
      await click(deleteButton)
      const footerCancel = within(
        await screen.findByRole("dialog", { name: "Delete this macro?" }),
      ).getByRole("button", { name: "Cancel" })
      await waitFor(() => expect(document.activeElement).toBe(footerCancel))
      await click(footerCancel)
      await settle()
      expect(document.activeElement).toBe(deleteButton)
    }
    expect(listedNames()).toEqual(["Review", "Build", "Deploy"])
  })

  it("offers a visible Delete… button for the selected macro that confirms and deletes it", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    await click(entry("Build"))

    const footer = document.querySelector('[data-slot="modal-footer"]') as HTMLElement
    const deleteButton = within(footer).getByRole("button", { name: "Delete…" })
    const saveButton = within(footer).getByRole("button", { name: "Save" })
    expect(deleteButton.parentElement?.parentElement).toBe(saveButton.parentElement?.parentElement)
    await click(deleteButton)
    const confirm = await screen.findByRole("dialog", { name: "Delete this macro?" })
    expect(within(confirm).getByText("Build").getAttribute("data-slot")).toBe("inline-code")
    await click(within(confirm).getByRole("button", { name: "Delete" }))
    await settle()

    expect(listedNames()).toEqual(["Review", "Deploy"])
  })

  it("names each row's menu for its own macro, even when several are untitled", () => {
    seed([
      { name: "", text: "first", surface: "agent" },
      { name: "", text: "second", surface: "agent" },
    ])
    render(<MacrosDialog />)
    const labels = screen
      .getAllByRole("button", { name: /^Actions for / })
      .map((button) => button.getAttribute("aria-label"))
    expect(labels).toEqual(["Actions for untitled macro 1", "Actions for untitled macro 2"])
  })

  it("leaves no actions menu beside the Name field", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)

    const nameGroup = screen.getByLabelText("Name").closest("[data-form-layout]")
    expect(nameGroup?.querySelector("button")).toBeNull()
    expect(screen.getByRole("button", { name: "Actions for Review" })).toBeTruthy()
  })

  it("counts each filter, a macro on both under both, and lists what it counts", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    const filter = screen.getByRole("radiogroup", { name: "Show macros for" })
    const choices = within(filter).getAllByRole("radio").map((t) => t.textContent)
    expect(choices).toEqual(["All3", "Agent2", "Terminal2"])

    await click(within(filter).getByRole("radio", { name: /Terminal/ }))
    expect(listedNames()).toEqual(["Build", "Deploy"])
    // The selected macro was filtered out, so the first one listed is selected.
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "Build")
  })

  it("searches names and text", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    await typeInto("Search macros", "CARGO")
    expect(listedNames()).toEqual(["Build"])
  })

  it("moves the selection with the arrow keys", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    // Past the dialog's own initial focus, which lands a moment after opening.
    await act(() => new Promise((resolve) => setTimeout(resolve, 0)))
    await act(async () => {
      fireEvent.keyDown(row("Review"), { key: "ArrowDown" })
    })
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "Build")
    expect(document.activeElement).toBe(row("Build"))
    await act(async () => {
      fireEvent.keyDown(row("Build"), { key: "End" })
    })
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "Deploy")
  })

  it("refuses to save an invalid list, says why with the name as a chip, and leads to the macro at fault", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    await typeInto("Name", "Build")
    const problem = screen.getByText(/Duplicate macro name/)
    expect(problem.textContent).toBe("Duplicate macro name: Build.")
    expect(within(problem).getByText("Build").getAttribute("data-slot")).toBe("inline-code")
    expect(save()).toHaveProperty("disabled", true)

    // The second of the two is the one at fault.
    await click(entry("Deploy"))
    await click(screen.getByRole("button", { name: "Show the macro" }))
    const selected = screen.getAllByRole("row").map((r) => r.getAttribute("aria-selected"))
    expect(selected).toEqual(["false", "true", "false"])
    const name = screen.getByLabelText("Name")
    expect(name).toHaveProperty("value", "Build")
    // The field at fault is read with the sentence, which is no live region.
    expect(name.getAttribute("aria-invalid")).toBe("true")
    expect(name.getAttribute("aria-describedby")).toBe(problem.id)
    expect(problem.getAttribute("role")).toBeNull()
  })

  it("does not call a new macro nameless before anything was typed into it", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    await click(screen.getByRole("button", { name: "New" }))
    expect(screen.queryByText(/needs a name/)).toBeNull()
    expect(save()).toHaveProperty("disabled", true)

    await typeInto("Text", "ship it")
    expect(screen.getByText("Every macro needs a name.")).toBeTruthy()
  })

  it("keeps the macro that blocks Save in the list whatever the search or the filter", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    await click(screen.getByRole("button", { name: "New" }))
    await typeInto("Search macros", "CARGO")
    expect(screen.getAllByRole("row")).toHaveLength(2)
    // An untitled macro is numbered by its place among the rows on screen.
    expect(screen.getByRole("button", { name: "Actions for untitled macro 2" })).toBeTruthy()
    const filter = screen.getByRole("radiogroup", { name: "Show macros for" })
    await click(within(filter).getByRole("radio", { name: /Terminal/ }))
    expect(screen.getAllByRole("row")).toHaveLength(2)
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "")
  })

  it("says a filter is empty without speaking of a search nobody typed", async () => {
    seed([{ name: "Review", text: "review this", surface: "agent" }])
    render(<MacrosDialog />)
    const filter = screen.getByRole("radiogroup", { name: "Show macros for" })
    await click(within(filter).getByRole("radio", { name: /Terminal/ }))
    expect(screen.queryByText(/search/)).toBeNull()
    expect(screen.getAllByText("No macro is shown on terminals.").length).toBeGreaterThan(0)
  })

  it("duplicates an untitled macro without a leading space in the copy's name", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    await click(screen.getByRole("button", { name: "New" }))
    await menuPick("Duplicate")
    const name = (screen.getByLabelText("Name") as HTMLInputElement).value
    expect(name).toBe(name.trimStart())
  })

  it("with no macros offers a New macro, which opens an empty editor", async () => {
    seed([])
    render(<MacrosDialog />)
    expect(screen.getByText("No macros yet")).toBeTruthy()
    await click(screen.getByRole("button", { name: "New macro" }))
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "")
    expect(screen.getByText("1 unsaved change")).toBeTruthy()
  })

  it("seeds from the bootstrap when it opened before the macros loaded", () => {
    seed(seedMacros, { draft: null })
    render(<MacrosDialog />)
    expect(listedNames()).toEqual(["Review", "Build", "Deploy"])
    expect(screen.queryByText(/unsaved change/)).toBeNull()
  })

  it("moves desktop focus from Close to Search macros once bootstrap finishes loading", async () => {
    mockState = {
      macrosDialogOpen: true,
      macrosDraft: null,
      macrosConflict: null,
      macrosDraftEpoch: 0,
      bootstrap: null,
    } as unknown as DuxState
    const { rerender } = render(<MacrosDialog />)
    await settle()
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Close" }))

    seed(seedMacros, { draft: null })
    rerender(<MacrosDialog />)
    await settle()
    expect(document.activeElement).toBe(screen.getByLabelText("Search macros"))
  })
})

describe("MacrosDialog on a phone", () => {
  it("opens a macro from the list as a second step, and Back returns to the list", async () => {
    phone = true
    seed(seedMacros)
    render(<MacrosDialog />)
    expect(screen.queryByLabelText("Name")).toBeNull()

    await click(entry("Build"))
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "Build")
    expect(screen.queryByRole("treegrid")).toBeNull()

    await typeInto("Text", "cargo build --release")
    expect(screen.getByRole("button", { name: "Save 1 change" })).toBeTruthy()

    await click(screen.getByRole("button", { name: "Back to all macros" }))
    expect(within(row("Build")).getByText("Unsaved changes:")).toBeTruthy()
    expect(saveMacrosMock).not.toHaveBeenCalled()
  })

  it("names the macro its menu belongs to, then heads each group", async () => {
    phone = true
    seed(seedMacros)
    render(<MacrosDialog />)
    await click(screen.getByRole("button", { name: "Actions for Build" }))
    await screen.findByRole("menuitem", { name: "Duplicate" })
    expect(
      [...document.querySelectorAll('[data-slot="dropdown-menu-label"]')].map(
        (label) => label.textContent,
      ),
    ).toEqual(["Build", "Remove"])
  })

  it("opens straight on the macro edits set aside were left on", () => {
    phone = true
    seed(seedMacros, { select: 2 })
    render(<MacrosDialog />)
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "Deploy")
  })

  it("Back from a macro's editor returns to the list, and from the list closes", async () => {
    phone = true
    seed(seedMacros)
    render(<MacrosDialog />)
    await click(entry("Build"))
    await typeInto("Text", "cargo build --release")

    await back()
    expect(screen.queryByLabelText("Name")).toBeNull()
    expect(screen.getByRole("treegrid")).toBeTruthy()
    expect(setAsideMock).not.toHaveBeenCalled()
    expect(closeMacrosDialogMock).not.toHaveBeenCalled()

    await back()
    expect(setAsideMock).toHaveBeenCalledTimes(1)
  })

  it("Back goes to the list first when it opened straight on a macro", async () => {
    phone = true
    seed(seedMacros, { select: 2 })
    render(<MacrosDialog />)
    await settle()
    await back()
    expect(screen.getByRole("treegrid")).toBeTruthy()
    expect(closeMacrosDialogMock).not.toHaveBeenCalled()
  })

  it("puts focus in the editor it opens, and back on the row it came from", async () => {
    phone = true
    seed(seedMacros)
    render(<MacrosDialog />)
    await settle()
    await press(row("Build"), "Enter")
    await settle()
    const editor = screen.getByRole("dialog", { name: "Edit macro" })
    expect(editor.contains(document.activeElement)).toBe(true)

    await click(screen.getByRole("button", { name: "Back to all macros" }))
    await settle()
    expect(document.activeElement).toBe(row("Build"))

    await press(row("Build"), "Enter")
    await settle()
    await back()
    expect(document.activeElement).toBe(row("Build"))
  })

  it("lands on the neighbouring row after a delete from the editor", async () => {
    phone = true
    seed(seedMacros)
    render(<MacrosDialog />)
    await click(entry("Build"))
    await click(screen.getByRole("button", { name: "Delete…" }))
    const confirm = await screen.findByRole("dialog", { name: "Delete this macro?" })
    await click(within(confirm).getByRole("button", { name: "Delete" }))
    await settle()
    expect(screen.queryByLabelText("Name")).toBeNull()
    expect(document.activeElement).toBe(row("Deploy"))
  })

  it("keeps Delete… off the list step and in the editor", async () => {
    phone = true
    seed(seedMacros)
    render(<MacrosDialog />)
    await settle()

    expect(screen.getByRole("treegrid")).toBeTruthy()
    expect(screen.queryByRole("button", { name: "Delete…" })).toBeNull()

    await click(entry("Build"))
    await settle()
    expect(screen.getByRole("button", { name: "Delete…" })).toBeTruthy()
    await click(screen.getByRole("button", { name: "Delete…" }))
    const confirm = await screen.findByRole("dialog", { name: "Delete this macro?" })
    await click(within(confirm).getByRole("button", { name: "Delete" }))
    await settle()
    expect(screen.getByRole("treegrid")).toBeTruthy()
    expect(screen.queryByRole("button", { name: "Delete…" })).toBeNull()
  })

  it("moves the selection with the arrow keys, so focus, the selected row and the tab stop agree", async () => {
    phone = true
    seed(seedMacros)
    render(<MacrosDialog />)
    await settle()
    await press(row("Review"), "ArrowDown")
    expect(document.activeElement).toBe(row("Build"))
    expect(row("Build").getAttribute("aria-selected")).toBe("true")
    expect(row("Review").getAttribute("aria-selected")).toBe("false")
    expect(row("Build").tabIndex).toBe(0)
    expect(row("Review").tabIndex).toBe(-1)
    // Moving does not open it.
    expect(screen.queryByLabelText("Name")).toBeNull()
  })
})

describe("MacrosDialog stale save", () => {
  const stale =
    "The macro list changed after this dialog read it, so nothing was saved. Reload macros shows the list as it is now and drops your edits. Keep editing keeps them, but saving them is refused until you reload."

  it("says the list changed and offers to reload it or keep editing", async () => {
    seed(seedMacros, { conflict: stale })
    render(<MacrosDialog />)

    const notice = screen.getByRole("alert")
    expect(notice.textContent).toContain("changed after this dialog read it")
    // Reloading throws the edits away, so keeping them is what has focus, and
    // the dialog's own choice of focus on opening leaves it there.
    const keep = screen.getByRole("button", { name: "Keep editing" })
    await settle()
    expect(document.activeElement).toBe(keep)

    await click(screen.getByRole("button", { name: "Reload macros" }))
    expect(reloadMacrosDraftMock).toHaveBeenCalledTimes(1)

    await click(keep)
    expect(dismissMacrosConflictMock).toHaveBeenCalledTimes(1)
  })

  it("starts over from a reloaded list in place, without opening the dialog again", async () => {
    seed(seedMacros)
    const { rerender } = render(<MacrosDialog />)
    await typeInto("Text", "changed")
    expect(screen.getByText("1 unsaved change")).toBeTruthy()
    const dialog = screen.getByRole("dialog", { name: "Macros" })

    // What a reload leaves in the store: the saved list as a new draft.
    const reloaded = [{ name: "Lint", text: "cargo clippy", surface: "terminal" as const }]
    seed(reloaded)
    mockState = { ...mockState, macrosDraftEpoch: 1 }
    rerender(<MacrosDialog />)
    expect(listedNames()).toEqual(["Lint"])
    expect(screen.queryByText(/unsaved change/)).toBeNull()
    expect(screen.getByRole("dialog", { name: "Macros" })).toBe(dialog)
  })

  it("shows the refused edits as unsaved changes", () => {
    seed(seedMacros, {
      conflict: stale,
      draft: [{ name: "Review", text: "edited", surface: "agent", origin: 0 }],
    })
    render(<MacrosDialog />)
    expect(screen.getByText("3 unsaved changes")).toBeTruthy()
  })
})

describe("MacrosDialog brings the selected macro into view", () => {
  let scrolled: Element[]
  beforeEach(() => {
    scrolled = []
    Element.prototype.scrollIntoView = function (this: Element) {
      scrolled.push(this)
    }
  })
  afterEach(() => {
    delete (Element.prototype as Partial<Element>).scrollIntoView
  })

  it("when it opens on the macro edits set aside were left on", () => {
    seed(seedMacros, { select: 2 })
    render(<MacrosDialog />)
    expect(scrolled).toContain(row("Deploy"))
  })

  it("when Show the macro leads to it, with focus in its name", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    await typeInto("Name", "Build")
    await click(entry("Deploy"))
    scrolled = []
    await click(screen.getByRole("button", { name: "Show the macro" }))
    await settle()
    const shown = screen.getAllByRole("row").find((r) => r.getAttribute("aria-selected") === "true")
    expect(scrolled).toContain(shown)
    expect(document.activeElement).toBe(screen.getByLabelText("Name"))
  })

  it("not when a press on the row selected it", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    scrolled = []
    await click(entry("Deploy"))
    expect(scrolled).not.toContain(row("Deploy"))
  })
})

describe("MacrosDialog focus on a phone", () => {
  it("opens under a finger with focus on the dialog, not on New or the search field", async () => {
    phone = true
    vi.stubGlobal(
      "matchMedia",
      vi.fn((query: string) => ({
        matches: query === "(pointer: coarse)",
        media: query,
        addEventListener: () => {},
        removeEventListener: () => {},
      })),
    )
    seed(seedMacros)
    render(<MacrosDialog />)
    await settle()
    expect(document.activeElement).toBe(screen.getByRole("dialog", { name: "Macros" }))
  })

  it("opens under a mouse in the phone's layout with focus in the search field", async () => {
    phone = true
    seed(seedMacros)
    render(<MacrosDialog />)
    await settle()
    expect(document.activeElement).toBe(screen.getByLabelText("Search macros"))
  })

  it("hands focus back to the control that opened it after a Save from a macro's editor", async () => {
    phone = true
    const { openMacrosDialog } = await import("@/lib/store")
    const { rerender } = render(<button>Run a macro</button>)
    const trigger = screen.getByRole("button", { name: "Run a macro" })
    openMacrosDialog(() => trigger)
    seed(seedMacros)
    rerender(
      <>
        <button>Run a macro</button>
        <MacrosDialog />
      </>,
    )
    await settle()
    await click(entry("Build"))
    await typeInto("Text", "cargo build --release")
    await settle()
    await click(screen.getByRole("button", { name: "Save 1 change" }))
    expect(saveMacrosMock).toHaveBeenCalledTimes(1)
    mockState = { ...mockState, macrosDialogOpen: false }
    rerender(
      <>
        <button>Run a macro</button>
        <MacrosDialog />
      </>,
    )
    await settle()
    expect(document.activeElement).toBe(trigger)
  })

  // The phone's app menu is a sheet that has closed by the time the dialog
  // does, taking the row that opened the dialog with it.
  it("hands focus back to the app menu's button when opened from the menu sheet", async () => {
    phone = true
    const { openMacrosDialog } = await import("@/lib/store")
    const { rerender } = render(
      <>
        <button>Menu</button>
        <div role="dialog">
          <button>Edit macros…</button>
        </div>
      </>,
    )
    const menuButton = screen.getByRole("button", { name: "Menu" })
    fireEvent.pointerDown(menuButton)
    const menuRow = screen.getByRole("button", { name: "Edit macros…" })
    menuRow.focus()
    fireEvent.pointerDown(menuRow)
    openMacrosDialog()
    seed(seedMacros)
    rerender(
      <>
        <button>Menu</button>
        <MacrosDialog />
      </>,
    )
    await settle()
    await click(entry("Build"))
    await typeInto("Text", "cargo build --release")
    await settle()
    await click(screen.getByRole("button", { name: "Save 1 change" }))
    mockState = { ...mockState, macrosDialogOpen: false }
    rerender(
      <>
        <button>Menu</button>
        <MacrosDialog />
      </>,
    )
    await settle()
    expect(document.activeElement).toBe(menuButton)
  })
})

// jsdom lays nothing out, so the room and the row report the sizes a browser
// measured: a 403px room over 52px rows with a 2px gap holds seven whole rows.
describe("MacrosDialog list on a computer", () => {
  beforeEach(() => {
    vi.stubGlobal(
      "ResizeObserver",
      class {
        observe() {}
        disconnect() {}
      },
    )
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(403)
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function (this: HTMLElement) {
      return this.getAttribute("role") === "row" ? 52 : 0
    })
    vi.spyOn(window, "getComputedStyle").mockReturnValue({ rowGap: "2px" } as CSSStyleDeclaration)
  })
  afterEach(() => {
    vi.restoreAllMocks()
  })

  it("ends on a whole row", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    await settle()
    const scroller = screen.getByRole("treegrid").parentElement!
    expect(scroller.style.height).toBe(`${7 * 54 - 2}px`)
  })
})

// A confirm dims what is behind it with its own overlay, which base-ui draws
// only for a dialog that is not nested inside another.
describe("MacrosDialog confirms", () => {
  it("draw an overlay of their own over the dialog", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    await click(entry("Deploy"))
    await menuPick("Delete…")
    await screen.findByRole("dialog", { name: "Delete this macro?" })
    expect(document.querySelectorAll('[data-slot="dialog-overlay"]')).toHaveLength(2)
  })

  it("close alone on Escape, leaving the dialog open", async () => {
    seed(seedMacros)
    render(<MacrosDialog />)
    await click(entry("Deploy"))
    await menuPick("Delete…")
    const confirm = await screen.findByRole("dialog", { name: "Delete this macro?" })
    await settle()
    await press(within(confirm).getByRole("button", { name: "Cancel" }), "Escape")
    await settle()
    expect(screen.queryByRole("dialog", { name: "Delete this macro?" })).toBeNull()
    expect(screen.queryByRole("dialog", { name: "Discard unsaved changes?" })).toBeNull()
    expect(closeMacrosDialogMock).not.toHaveBeenCalled()
  })

  it("draw an overlay of their own over the phone's editor", async () => {
    phone = true
    seed(seedMacros)
    render(<MacrosDialog />)
    await click(entry("Deploy"))
    await settle()
    await click(screen.getByRole("button", { name: "Delete…" }))
    await screen.findByRole("dialog", { name: "Delete this macro?" })
    const overlays = document.querySelectorAll('[data-slot="dialog-overlay"], [data-slot="sheet-overlay"]')
    expect(overlays).toHaveLength(2)
  })
})
