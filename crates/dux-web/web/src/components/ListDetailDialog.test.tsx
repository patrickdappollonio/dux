// @vitest-environment jsdom
import { useRef, useState } from "react"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react"
import type { DragEndEvent } from "@dnd-kit/core"
import { Copy, RotateCcw, Trash2, TriangleAlert, Wrench } from "lucide-react"

import { Notice } from "@/components/Notice"
import { InlineCode } from "@/components/ui/inline-code"
import { Input } from "@/components/ui/input"
import { FormGroup } from "@/components/ui/form-group"
import { Modal } from "@/components/modal"
import { ProviderIcon } from "@/components/ProviderIcon"
import { chip, prose } from "@/lib/prose"
import type { ProviderMark } from "@/lib/providerMark"

const dragEndHandlers: ((event: DragEndEvent) => void)[] = []
const useSortableCalls = vi.fn()
const dragPointerDown = vi.fn()
const dragMouseDown = vi.fn()
const dragTouchStart = vi.fn()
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
  useSortable: (args: unknown) => {
    useSortableCalls(args)
    return {
      attributes: {},
      listeners: {
        onPointerDown: dragPointerDown,
        onMouseDown: dragMouseDown,
        onTouchStart: dragTouchStart,
      },
      setNodeRef: () => {},
      transform: null,
      transition: undefined,
      isDragging: false,
    }
  },
}))

let phone = false
vi.mock("@/hooks/use-mobile", () => ({
  MOBILE_BREAKPOINT: 768,
  isMobileViewport: () => phone,
  useIsMobile: () => phone,
}))

function installStubs() {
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

const { ListDetailDialog } = await import("./ListDetailDialog")
const { listDetailDragId } = await import("./listDetailState")
type ListDetailHandle<K extends string | number, F extends string = string> =
  import("./ListDetailDialog").ListDetailHandle<K, F>
const { openModals } = await import("@/lib/modalHistory")

interface Tool {
  id: string
  name: string
  command: string
  origin: "shipped" | "custom"
  mark: ProviderMark | null
  modified?: boolean
}

type ToolFilter = "all" | "shipped" | "custom"

const SEED_TOOLS: Tool[] = [
  { id: "claude", name: "claude", command: "claude", origin: "shipped", mark: "claude" },
  { id: "codex", name: "codex", command: "codex --quiet", origin: "shipped", mark: "codex" },
  { id: "aider", name: "aider", command: "", origin: "custom", mark: null, modified: true },
]

interface HarnessProps {
  open?: boolean
  initial?: Tool[]
  items?: Tool[]
  loading?: boolean
  loadError?: { message: React.ReactNode; saveDisabledReason: string; onRetry: () => void } | null
  saving?: boolean
  changes?: number
  invalid?: boolean
  problem?: {
    key: string
    message: ReturnType<typeof prose>
    showLabel: string
    hideWhenOnScreen?: boolean
  } | null
  pinnedKey?: string | null
  stale?: { message: React.ReactNode; onKeepEditing: () => void; onReload: () => void } | null
  extraNotice?: React.ReactNode
  reorderable?: boolean
  session?: string
  initialSelectedKey?: string | null
  controllerRef?: React.RefObject<ListDetailHandle<string, ToolFilter> | null>
  focusCommandAsPrimary?: boolean
  onRenderListDetail?: () => void
  onActiveKeyChange?: (key: string | null) => void
  onSave?: (activeKey: string | null) => void
  onClose?: (reason: string) => void
  onSetAside?: (activeKey: string | null) => void
  onReorder?: (activeKey: string, overKey: string) => void
  onReset?: (id: string) => void
}

function ToolHarness({
  open = true,
  initial = SEED_TOOLS,
  items: controlledItems,
  loading = false,
  loadError = null,
  saving = false,
  changes: fixedChanges,
  invalid = false,
  problem = null,
  pinnedKey = null,
  stale = null,
  extraNotice = null,
  reorderable = false,
  session = "s0",
  initialSelectedKey = null,
  controllerRef: externalController,
  focusCommandAsPrimary = false,
  onRenderListDetail,
  onActiveKeyChange,
  onSave = vi.fn(),
  onClose = vi.fn(),
  onSetAside,
  onReorder,
  onReset = vi.fn(),
}: HarnessProps) {
  const [internalItems, setItems] = useState<Tool[]>(initial)
  const items = controlledItems ?? internalItems
  const [nextId, setNextId] = useState(1)
  const [deleteId, setDeleteId] = useState<string | null>(null)
  const deleted = useRef(false)
  const internalController = useRef<ListDetailHandle<string, ToolFilter>>(null)
  const controller = externalController ?? internalController

  const dirtyCount = fixedChanges ?? items.filter((item) => item.modified).length
  const deleting = items.find((item) => item.id === deleteId) ?? null

  return (
    <>
      <ListDetailDialog<Tool, string, ToolFilter>
        open={open}
        session={session}
        onClose={onClose}
        controllerRef={controller}
        title="Tools"
        description={
          <>
            Command-line programs saved in <InlineCode>config.toml</InlineCode>.
          </>
        }
        phoneEditTitle="Edit tool"
        phoneBackLabel="all tools"
        listLabel="Tools"
        loading={
          loading
            ? { message: "Loading the tools…", saveDisabledReason: "The tools are still loading." }
            : null
        }
        loadError={loadError}
        saving={saving}
        onActiveKeyChange={onActiveKeyChange}
        items={items}
        itemKey={(item) => item.id}
        initialSelectedKey={initialSelectedKey}
        pinnedKey={pinnedKey}
        describeRow={(item) => ({
          icon: <ProviderIcon mark={item.mark} />,
          title: item.name,
          emptyTitle: "Untitled tool",
          subtitle: item.command,
          emptySubtitle: "No command yet",
          meta: item.origin === "shipped" ? "Shipped" : "Custom",
          modified: item.modified === true,
        })}
        search={{
          label: "Search tools",
          placeholder: "Filter tools by name or command",
          match: (item, needle) =>
            needle === "" ||
            item.name.toLowerCase().includes(needle) ||
            item.command.toLowerCase().includes(needle),
        }}
        filters={{
          label: "Show tools",
          options: [
            { value: "all", label: "All", match: () => true },
            { value: "shipped", label: "Shipped", match: (item) => item.origin === "shipped" },
            { value: "custom", label: "Custom", match: (item) => item.origin === "custom" },
          ],
        }}
        emptyFilteredText={({ needle, filter }) => {
          onRenderListDetail?.()
          return needle !== ""
            ? "No tool matches the search."
            : filter === "custom"
              ? "No custom tools yet."
              : "No shipped tools."
        }}
        emptyState={{
          icon: <Wrench />,
          title: "No tools yet",
          description: "Add a command-line tool to run here.",
          actionLabel: "New tool",
        }}
        onAdd={({ filter }) => {
          const id = `new-${nextId}`
          setNextId((n) => n + 1)
          setItems((prev) => [
            ...prev,
            { id, name: "", command: "", origin: "custom", mark: null, modified: true },
          ])
          return { key: id, filter: filter === "shipped" ? "all" : (filter ?? undefined) }
        }}
        onReorder={
          reorderable
            ? (activeKey, overKey) => {
                onReorder?.(activeKey, overKey)
                setItems((prev) => {
                  const from = prev.findIndex((i) => i.id === activeKey)
                  const to = prev.findIndex((i) => i.id === overKey)
                  if (from === -1 || to === -1 || from === to) return prev
                  const next = prev.slice()
                  const [moved] = next.splice(from, 1)
                  next.splice(to, 0, moved)
                  return next
                })
              }
            : undefined
        }
        itemMenu={(item) => ({
          label: `Actions for ${item.name || "this tool"}`,
          sheetTitle: item.name || "Untitled tool",
          groups: [
            {
              heading: "Tool",
              items: [
                {
                  label: "Duplicate",
                  icon: <Copy />,
                  onSelect: () => {
                    const id = `copy-${nextId}`
                    setNextId((n) => n + 1)
                    setItems((prev) => [
                      ...prev,
                      { ...item, id, name: `${item.name} copy`, origin: "custom", modified: true },
                    ])
                    controller.current?.selectAndFocus(id)
                  },
                },
              ],
            },
            {
              heading: item.origin === "shipped" ? "Shipped values" : "Remove",
              items: [
                item.origin === "shipped"
                  ? {
                      label: "Put back the shipped values…",
                      icon: <RotateCcw />,
                      disabled: !item.modified,
                      onSelect: () => onReset(item.id),
                    }
                  : {
                      label: "Delete…",
                      icon: <Trash2 />,
                      opensDialog: true,
                      onSelect: () => setDeleteId(item.id),
                    },
              ],
            },
          ],
        })}
        deleteAction={{
          label: "Delete…",
          canDelete: (item) => item.origin === "custom",
          onSelect: (item) => setDeleteId(item.id),
        }}
        renderDetail={(item, { primaryFocusRef, problemId }) => (
          <div className="flex flex-col gap-3">
            <FormGroup
              layout="stacked"
              control="single"
              label="Name"
              invalid={problem?.key === item.id}
              describedBy={problem?.key === item.id ? problemId : undefined}
            >
              {(field) => (
                <Input
                  {...field}
                  ref={focusCommandAsPrimary ? undefined : primaryFocusRef}
                  value={item.name}
                  onChange={(e) =>
                    setItems((prev) =>
                      prev.map((row) =>
                        row.id === item.id ? { ...row, name: e.target.value, modified: true } : row,
                      ),
                    )
                  }
                />
              )}
            </FormGroup>
            <FormGroup layout="stacked" control="single" label="Command">
              {(field) => (
                <Input
                  {...field}
                  ref={focusCommandAsPrimary ? primaryFocusRef : undefined}
                  value={item.command}
                  onChange={(e) =>
                    setItems((prev) =>
                      prev.map((row) =>
                        row.id === item.id
                          ? { ...row, command: e.target.value, modified: true }
                          : row,
                      ),
                    )
                  }
                />
              )}
            </FormGroup>
          </div>
        )}
        problem={problem}
        extraNotice={extraNotice}
        staleNotice={
          stale
            ? {
                message: stale.message,
                reloadLabel: "Reload tools",
                onKeepEditing: stale.onKeepEditing,
                onReload: stale.onReload,
              }
            : null
        }
        unsavedEdits={{
          changes: dirtyCount,
          holder: "The tools have",
          leaves: [chip("config.toml")],
          setAside: onSetAside,
        }}
        onSave={onSave}
        saveDisabledReason={invalid ? prose`Fix the invalid tool before saving.` : null}
        unchangedSaveReason="Nothing has changed since the tools were saved."
      />
      <Modal
        kind="confirm"
        open={deleting !== null}
        onClose={() => setDeleteId(null)}
        title="Delete this tool?"
        description="Removes the tool from the draft."
        cancelLabel="Cancel"
        confirm={{
          label: "Delete",
          tone: "destructive",
          onSelect: () => {
            if (deleteId === null) return
            setItems((prev) => prev.filter((item) => item.id !== deleteId))
            controller.current?.afterRemove(deleteId)
            deleted.current = true
            setDeleteId(null)
          },
        }}
        finalFocus={() => {
          if (!deleted.current) return controller.current?.menuFocusTarget() ?? true
          deleted.current = false
          return controller.current?.listFocusTarget() ?? true
        }}
      />
    </>
  )
}

function listedNames(): string[] {
  return screen
    .getAllByRole("row")
    .map((r) => r.querySelector(".font-medium")?.textContent ?? "(missing)")
}

function row(name: string): HTMLElement {
  const found = screen
    .getAllByRole("row")
    .find((r) => r.querySelector(".font-medium")?.textContent === name)
  if (!found) throw new Error(`no row ${name}`)
  return found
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

async function press(el: HTMLElement, key: string) {
  await act(async () => {
    fireEvent.keyDown(el, { key })
  })
}

async function settle() {
  await act(() => new Promise((resolve) => setTimeout(resolve, 20)))
}

beforeEach(() => {
  installStubs()
  phone = false
  dragEndHandlers.length = 0
  useSortableCalls.mockReset()
  dragPointerDown.mockReset()
  dragMouseDown.mockReset()
  dragTouchStart.mockReset()
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe("ListDetailDialog rows and framing", () => {
  it("renders title, description with chip, and rows with icon, two lines, italic empty note, right label, unsaved dot and selected state", () => {
    render(<ToolHarness />)

    expect(screen.getByRole("dialog", { name: "Tools" })).toBeTruthy()
    expect(screen.getByText("config.toml").getAttribute("data-slot")).toBe("inline-code")

    const claudeRow = row("claude")
    expect(claudeRow.getAttribute("aria-selected")).toBe("true")
    expect(claudeRow.querySelector('[data-provider-mark="claude"]')).toBeTruthy()
    expect(within(claudeRow).getByText("Shipped")).toBeTruthy()
    expect(within(claudeRow).queryByText("Unsaved changes:")).toBeNull()
    const monoLine = claudeRow.querySelector(".font-mono")
    expect(monoLine?.textContent).toBe("claude")

    const aiderRow = row("aider")
    expect(aiderRow.getAttribute("aria-selected")).toBe("false")
    expect(aiderRow.querySelector('[data-provider-mark="robot"]')).toBeTruthy()
    expect(within(aiderRow).getByText("Custom")).toBeTruthy()
    expect(within(aiderRow).getByText("Unsaved changes:")).toBeTruthy()
    const emptyNote = within(aiderRow).getByText("No command yet")
    expect(emptyNote.className).toContain("italic")
    expect(emptyNote.className).not.toContain("font-mono")
  })

  it("renders filter tabs with counts and narrows the list and selection", async () => {
    render(<ToolHarness />)
    const filter = screen.getByRole("radiogroup", { name: "Show tools" })
    expect(within(filter).getAllByRole("radio").map((r) => r.textContent)).toEqual([
      "All3",
      "Shipped2",
      "Custom1",
    ])

    await click(within(filter).getByRole("radio", { name: /Custom/ }))
    expect(listedNames()).toEqual(["aider"])
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "aider")
  })

  it("searches with the caller's label and matcher, highlights matches, and respects pinnedKey", async () => {
    render(<ToolHarness pinnedKey="aider" />)
    const search = screen.getByLabelText("Search tools")
    await act(async () => {
      fireEvent.change(search, { target: { value: "QUIET" } })
    })

    expect(listedNames()).toEqual(["codex", "aider"])
    const mark = row("codex").querySelector("mark")
    expect(mark?.textContent).toBe("quiet")

    await act(async () => {
      fireEvent.change(search, { target: { value: "zzzz" } })
    })
    // Only the pinned item remains.
    expect(listedNames()).toEqual(["aider"])
  })

  it("shows the caller's empty search message when nothing matches", async () => {
    render(<ToolHarness />)
    await act(async () => {
      fireEvent.change(screen.getByLabelText("Search tools"), { target: { value: "missing" } })
    })
    expect(screen.getAllByText("No tool matches the search.").length).toBeGreaterThan(0)
  })
  it("shows the loading line and disables Save while loading", () => {
    render(<ToolHarness loading changes={1} />)
    expect(screen.getByText("Loading the tools…")).toBeTruthy()
    expect(screen.queryByRole("treegrid")).toBeNull()
    expect(screen.getByRole("button", { name: "Save" })).toHaveProperty("disabled", true)
  })
})

describe("ListDetailDialog selection, New and per-entry menu", () => {
  it("selects on click and moves selection with arrow keys", async () => {
    render(<ToolHarness />)
    await settle()

    await click(entry("codex"))
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "codex")
    expect(row("codex").getAttribute("aria-selected")).toBe("true")

    await press(row("codex"), "ArrowDown")
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "aider")
    expect(document.activeElement).toBe(row("aider"))

    await press(row("aider"), "Home")
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "claude")
    expect(document.activeElement).toBe(row("claude"))
  })

  it("draws each entry's menu on its row, not in the detail, and opening one does not select", async () => {
    render(<ToolHarness />)
    await settle()

    const detailPane = document.querySelector('[data-slot="list-detail-pane"]')
    expect(detailPane?.querySelector("button")).toBeNull()
    const trigger = screen.getByRole("button", { name: "Actions for aider" })
    expect(trigger.closest('[role="row"]')).toBe(row("aider"))

    await click(trigger)
    expect(row("aider").getAttribute("aria-selected")).toBe("false")
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "claude")
    expect(await screen.findByRole("menuitem", { name: "Delete…" })).toBeTruthy()
  })

  it("heads every group of items in a row's menu, on a computer and on a phone", async () => {
    for (const onPhone of [false, true]) {
      phone = onPhone
      render(<ToolHarness />)
      await settle()
      await click(screen.getByRole("button", { name: "Actions for aider" }))
      const first = await screen.findByRole("menuitem", { name: "Duplicate" })
      const menu = first.closest('[data-slot="dropdown-menu-content"]')!
      const groups = [...menu.querySelectorAll('[data-slot="dropdown-menu-group"]')]
      expect(groups.length, onPhone ? "groups on a phone" : "groups on a computer").toBe(2)
      for (const group of groups) {
        const heading = group.querySelector('[data-slot="dropdown-menu-label"]')
        expect(heading?.textContent?.trim(), "every group has a heading").toBeTruthy()
        expect(
          group.querySelectorAll('[data-slot="dropdown-menu-item"]').length,
          "every heading has an item under it",
        ).toBeGreaterThan(0)
      }
      cleanup()
    }
  })

  it("names the row its phone menu belongs to, leaving a computer's group names alone", async () => {
    for (const onPhone of [false, true]) {
      phone = onPhone
      render(<ToolHarness />)
      await settle()
      await click(screen.getByRole("button", { name: "Actions for aider" }))
      const first = await screen.findByRole("menuitem", { name: "Duplicate" })
      const menu = first.closest('[data-slot="dropdown-menu-content"]')!
      expect(
        [...menu.querySelectorAll('[data-slot="dropdown-menu-label"]')].map(
          (label) => label.textContent,
        ),
        onPhone ? "the row's name heads its phone menu" : "a computer menu keeps its groups' names",
      ).toEqual(onPhone ? ["aider", "Remove"] : ["Tool", "Remove"])
      cleanup()
    }
  })

  it("builds the list as a tree grid whose rows hold only cells, one of them the row's menu button", async () => {
    render(<ToolHarness reorderable />)
    await settle()

    const grid = screen.getByRole("treegrid", { name: "Tools" })
    expect(screen.queryByRole("listbox")).toBeNull()
    const rows = [...grid.children]
    expect(rows.map((el) => el.getAttribute("role"))).toEqual(SEED_TOOLS.map(() => "row"))
    for (const el of rows) {
      expect([...el.children].map((cell) => cell.getAttribute("role"))).toEqual([
        "gridcell",
        "gridcell",
      ])
    }
    const aider = screen.getByRole("row", { name: /aider/ })
    expect(within(aider).getByRole("button", { name: "Actions for aider" })).toBeTruthy()
    expect(aider.getAttribute("aria-label") ?? aider.textContent).not.toContain("Actions for")
  })

  it("tells apart the menu buttons of two entries with the same name by their place", async () => {
    const twin: Tool = { ...SEED_TOOLS[0], id: "claude-2" }
    render(<ToolHarness initial={[SEED_TOOLS[0], twin, SEED_TOOLS[2]]} />)
    await settle()

    const names = screen
      .getAllByRole("button", { name: /^Actions for / })
      .map((button) => button.getAttribute("aria-label"))
    expect(names).toEqual([
      "Actions for claude, row 1",
      "Actions for claude, row 2",
      "Actions for aider",
    ])
  })

  it("reaches a row's menu button with the arrow keys and keeps the list one Tab stop", async () => {
    render(<ToolHarness reorderable />)
    await settle()

    const grid = screen.getByRole("treegrid", { name: "Tools" })
    const stops = () => [...grid.querySelectorAll<HTMLElement>("*")].filter((el) => el.tabIndex === 0)
    expect(stops()).toEqual([row("claude")])

    const trigger = screen.getByRole("button", { name: "Actions for claude" })
    row("claude").focus()
    await press(row("claude"), "ArrowRight")
    expect(document.activeElement).toBe(trigger)
    expect(stops()).toEqual([trigger])

    await press(trigger, "ArrowLeft")
    expect(document.activeElement).toBe(row("claude"))
    expect(stops()).toEqual([row("claude")])

    await press(row("claude"), "ArrowRight")
    await click(trigger)
    const menuItem = await screen.findByRole("menuitem", { name: "Duplicate" })
    await press(menuItem, "Escape")
    await settle()
    expect(document.activeElement).toBe(trigger)
    expect(stops()).toEqual([trigger])
    expect(row("claude").getAttribute("aria-selected")).toBe("true")
  })

  it("moves through the list from a row's menu button as from a row, and goes back to the button's row without selecting it", async () => {
    render(<ToolHarness reorderable />)
    await settle()

    const grid = screen.getByRole("treegrid", { name: "Tools" })
    const stops = () => [...grid.querySelectorAll<HTMLElement>("*")].filter((el) => el.tabIndex === 0)
    const aiderMenu = screen.getByRole("button", { name: "Actions for aider" })
    aiderMenu.focus()
    await press(aiderMenu, "ArrowLeft")
    expect(document.activeElement).toBe(row("aider"))
    expect(row("claude").getAttribute("aria-selected")).toBe("true")
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "claude")
    expect(stops()).toEqual([row("aider")])

    aiderMenu.focus()
    await press(aiderMenu, "ArrowUp")
    expect(document.activeElement).toBe(row("codex"))
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "codex")
    expect(screen.queryByRole("menuitem")).toBeNull()

    const codexMenu = screen.getByRole("button", { name: "Actions for codex" })
    for (const [key, name] of [
      ["End", "aider"],
      ["Home", "claude"],
      ["ArrowDown", "aider"],
    ]) {
      codexMenu.focus()
      await press(codexMenu, key)
      expect(document.activeElement).toBe(row(name))
      expect(screen.getByLabelText("Name")).toHaveProperty("value", name)
    }
    expect(stops()).toEqual([row("aider")])
  })

  it("creates a new entry on New, clears search, selects it and focuses its primary field", async () => {
    render(<ToolHarness />)
    await act(async () => {
      fireEvent.change(screen.getByLabelText("Search tools"), { target: { value: "claude" } })
    })
    expect(listedNames()).toEqual(["claude"])

    await click(screen.getByRole("button", { name: "New" }))
    await settle()
    expect(screen.getByLabelText("Search tools")).toHaveProperty("value", "")
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "")
    expect(document.activeElement).toBe(screen.getByLabelText("Name"))
    expect(row("Untitled tool").getAttribute("aria-selected")).toBe("true")
  })

  it("shows the page empty state when there are no items and New tool creates one", async () => {
    render(<ToolHarness initial={[]} changes={0} />)
    expect(screen.getByText("No tools yet")).toBeTruthy()
    expect(screen.getByRole("button", { name: "Close" })).toBeTruthy()

    await click(screen.getByRole("button", { name: "New tool" }))
    await settle()
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "")
  })

  it("renders caller items in the per-entry menu and handles Duplicate and confirmed Delete focus", async () => {
    render(<ToolHarness />)

    // Shipped entry has Duplicate and disabled "Put back the shipped values…".
    await click(screen.getByRole("button", { name: "Actions for claude" }))
    const resetItem = await screen.findByRole("menuitem", { name: "Put back the shipped values…" })
    expect(resetItem.getAttribute("aria-disabled")).toBe("true")
    await click(screen.getByRole("menuitem", { name: "Duplicate" }))
    await settle()
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "claude copy")

    // Custom entry has Delete… which opens confirm with Cancel focused, and after Delete focuses neighbour.
    await click(entry("aider"))
    await click(screen.getByRole("button", { name: "Actions for aider" }))
    await click(await screen.findByRole("menuitem", { name: "Delete…" }))
    const confirm = await screen.findByRole("dialog", { name: "Delete this tool?" })
    const cancel = within(confirm).getByRole("button", { name: "Cancel" })
    await waitFor(() => expect(document.activeElement).toBe(cancel))

    await click(within(confirm).getByRole("button", { name: "Delete" }))
    await settle()
    expect(listedNames()).not.toContain("aider")
    expect(document.activeElement).toBe(row("claude copy"))
  })
})

describe("ListDetailDialog Save, unsaved count, notices and discard", () => {
  it("reports the unsaved count, holds off Save while invalid, and calls onSave when valid", async () => {
    const onSave = vi.fn()
    const { rerender } = render(<ToolHarness changes={0} onSave={onSave} />)
    expect(screen.queryByText(/unsaved change/)).toBeNull()
    expect(screen.getByRole("button", { name: "Save" })).toHaveProperty("disabled", true)

    rerender(<ToolHarness changes={1} invalid onSave={onSave} />)
    expect(screen.getByText("1 unsaved change")).toBeTruthy()
    expect(screen.getByRole("button", { name: "Save" })).toHaveProperty("disabled", true)

    rerender(<ToolHarness changes={2} invalid={false} onSave={onSave} />)
    expect(screen.getByText("2 unsaved changes")).toBeTruthy()
    const saveBtn = screen.getByRole("button", { name: "Save" })
    expect(saveBtn).toHaveProperty("disabled", false)
    await click(saveBtn)
    expect(onSave).toHaveBeenCalledWith("claude")
  })

  it("jumps to an off-screen problem entry via its link button and focuses its primary field", async () => {
    render(
      <ToolHarness
        changes={1}
        invalid
        problem={{
          key: "aider",
          message: prose`Tool ${chip("aider")} needs a command.`,
          showLabel: "Show the tool",
        }}
      />,
    )
    await settle()
    const problemLine = screen.getByText(/needs a command/)
    expect(problemLine.textContent).toBe("Tool aider needs a command.")
    expect(within(problemLine).getByText("aider").getAttribute("data-slot")).toBe("inline-code")
    const show = screen.getByRole("button", { name: "Show the tool" })
    // A standing-alone link: underlined in the link colour at rest.
    expect(show.className.split(" ")).toEqual(expect.arrayContaining(["underline", "text-primary"]))
    await click(show)
    await settle()

    expect(row("aider").getAttribute("aria-selected")).toBe("true")
    expect(document.activeElement).toBe(screen.getByLabelText("Name"))
    expect(screen.queryByRole("button", { name: "Show the tool" })).toBeNull()
  })

  it("shows the stale-save notice, keeps focus on Keep editing, and reseeds in place on session change", async () => {
    const onKeepEditing = vi.fn()
    const onReload = vi.fn()
    const { rerender } = render(
      <ToolHarness
        session="s0"
        stale={{
          message: "The tools changed after this dialog read them.",
          onKeepEditing,
          onReload,
        }}
      />,
    )

    const notice = screen.getByRole("alert")
    expect(notice.textContent).toContain("changed after this dialog read them")
    const keep = screen.getByRole("button", { name: "Keep editing" })
    await settle()
    expect(document.activeElement).toBe(keep)

    await click(screen.getByRole("button", { name: "Reload tools" }))
    expect(onReload).toHaveBeenCalledTimes(1)
    await click(keep)
    expect(onKeepEditing).toHaveBeenCalledTimes(1)

    const dialog = screen.getByRole("dialog", { name: "Tools" })
    await click(entry("codex"))
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "codex")

    rerender(<ToolHarness session="s1" stale={null} />)
    expect(screen.getByRole("dialog", { name: "Tools" })).toBe(dialog)
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "claude")
  })

  it("asks before discarding unsaved changes and sets aside on Back when provided", async () => {
    const onClose = vi.fn()
    const onSetAside = vi.fn()
    render(<ToolHarness changes={1} onClose={onClose} onSetAside={onSetAside} />)

    await click(screen.getByRole("button", { name: "Cancel" }))
    const ask = await screen.findByRole("dialog", { name: "Discard unsaved changes?" })
    const keep = within(ask).getByRole("button", { name: "Keep editing" })
    await waitFor(() => expect(document.activeElement).toBe(keep))
    await click(keep)
    expect(onClose).not.toHaveBeenCalled()

    await act(async () => {
      openModals().at(-1)!.close()
    })
    expect(onSetAside).toHaveBeenCalledWith("claude")
  })
})

describe("ListDetailDialog phone two-step layout", () => {
  it("shows the list first, opens an entry as a second step, and returns to the list with focus on the row", async () => {
    phone = true
    const onClose = vi.fn()
    render(<ToolHarness changes={1} onClose={onClose} />)
    await settle()

    expect(screen.queryByLabelText("Name")).toBeNull()
    expect(screen.getByRole("button", { name: "Save 1 change" })).toBeTruthy()

    await click(entry("codex"))
    await settle()
    expect(screen.getByRole("dialog", { name: "Edit tool" })).toBeTruthy()
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "codex")
    expect(screen.queryByRole("treegrid")).toBeNull()

    await click(screen.getByRole("button", { name: "Back to all tools" }))
    await settle()
    expect(screen.getByRole("treegrid")).toBeTruthy()
    expect(document.activeElement).toBe(row("codex"))
    expect(onClose).not.toHaveBeenCalled()

    // Browser Back from the edit step also returns to the list instead of closing.
    await press(row("codex"), "Enter")
    await settle()
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "codex")
    await act(async () => {
      openModals().at(-1)!.close()
    })
    await settle()
    expect(screen.getByRole("treegrid")).toBeTruthy()
    expect(document.activeElement).toBe(row("codex"))
    expect(onClose).not.toHaveBeenCalled()
  })
})

describe("ListDetailDialog drag-to-reorder opt-in", () => {
  it("mounts no drag context or sortables when onReorder is omitted", () => {
    render(<ToolHarness reorderable={false} />)
    expect(dragEndHandlers).toHaveLength(0)
    expect(useSortableCalls).not.toHaveBeenCalled()
  })

  it("never starts a drag from a row's menu button or an item in its open menu", async () => {
    render(<ToolHarness reorderable />)
    await settle()

    const trigger = screen.getByRole("button", { name: "Actions for aider" })
    await act(async () => {
      fireEvent.pointerDown(trigger)
      fireEvent.mouseDown(trigger)
      fireEvent.touchStart(trigger)
    })
    expect(dragPointerDown).not.toHaveBeenCalled()
    expect(dragMouseDown).not.toHaveBeenCalled()
    expect(dragTouchStart).not.toHaveBeenCalled()

    await click(trigger)
    const item = await screen.findByRole("menuitem", { name: "Delete…" })
    await act(async () => {
      fireEvent.pointerDown(item)
      fireEvent.mouseDown(item)
      fireEvent.touchStart(item)
    })
    expect(dragPointerDown).not.toHaveBeenCalled()
    expect(dragMouseDown).not.toHaveBeenCalled()
    expect(dragTouchStart).not.toHaveBeenCalled()

    await act(async () => {
      fireEvent.mouseDown(entry("aider"))
    })
    expect(dragMouseDown).toHaveBeenCalledTimes(1)
  })

  it("wires drag-to-reorder when the caller opts in with onReorder", async () => {
    const onReorder = vi.fn()
    render(<ToolHarness reorderable onReorder={onReorder} />)
    expect(dragEndHandlers.length).toBeGreaterThan(0)
    expect(useSortableCalls).toHaveBeenCalled()

    await act(async () => {
      dragEndHandlers.at(-1)!({
        active: { id: listDetailDragId("aider") },
        over: { id: listDetailDragId("claude") },
      } as DragEndEvent)
    })
    expect(onReorder).toHaveBeenCalledWith("aider", "claude")
    expect(listedNames()).toEqual(["aider", "claude", "codex"])
  })
})

describe("ListDetailDialog regressions and edge cases", () => {
  it("does not double-render when an inline staleNotice is unchanged across parent re-renders", async () => {
    const onRenderListDetail = vi.fn()
    const onKeepEditing = vi.fn()
    const onReload = vi.fn()
    const { rerender } = render(
      <ToolHarness
        onRenderListDetail={onRenderListDetail}
        stale={{
          message: "The tools changed after this dialog read them.",
          onKeepEditing,
          onReload,
        }}
      />,
    )
    onRenderListDetail.mockClear()

    // A fresh inline staleNotice object with the same message/reloadLabel must not trigger a render-time setState re-render.
    rerender(
      <ToolHarness
        onRenderListDetail={onRenderListDetail}
        stale={{
          message: "The tools changed after this dialog read them.",
          onKeepEditing,
          onReload,
        }}
      />,
    )
    expect(onRenderListDetail).toHaveBeenCalledTimes(1)

    // Same when message is inline JSX with a name chip.
    onRenderListDetail.mockClear()
    rerender(
      <ToolHarness
        onRenderListDetail={onRenderListDetail}
        stale={{
          message: (
            <>
              Changed in <InlineCode>config.toml</InlineCode>.
            </>
          ),
          onKeepEditing,
          onReload,
        }}
      />,
    )
    onRenderListDetail.mockClear()
    rerender(
      <ToolHarness
        onRenderListDetail={onRenderListDetail}
        stale={{
          message: (
            <>
              Changed in <InlineCode>config.toml</InlineCode>.
            </>
          ),
          onKeepEditing,
          onReload,
        }}
      />,
    )
    expect(onRenderListDetail).toHaveBeenCalledTimes(1)
  })

  it("seeds selection and moves desktop focus when loading finishes without bumping session", async () => {
    const { rerender } = render(<ToolHarness loading items={[]} changes={0} />)
    await settle()
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Close" }))

    rerender(<ToolHarness loading={false} items={SEED_TOOLS} changes={0} />)
    await settle()

    expect(row("claude").getAttribute("aria-selected")).toBe("true")
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "claude")
    expect(document.activeElement).toBe(screen.getByLabelText("Search tools"))
  })

  it("resets listFocus before ModalParts runs initialFocus when session changes on a phone", async () => {
    phone = true
    const { rerender } = render(<ToolHarness session="s0" items={SEED_TOOLS} />)
    await settle()

    await click(entry("codex"))
    await settle()
    expect(screen.getByRole("dialog", { name: "Edit tool" })).toBeTruthy()

    const reloaded: Tool[] = [
      { id: "claude", name: "claude-reloaded", command: "claude", origin: "shipped", mark: "claude" },
      { id: "codex", name: "codex-reloaded", command: "codex", origin: "shipped", mark: "codex" },
    ]
    rerender(<ToolHarness session="s1" items={reloaded} initialSelectedKey={null} />)
    await settle()

    expect(screen.getByRole("treegrid")).toBeTruthy()
    expect(document.activeElement).toBe(screen.getByLabelText("Search tools"))
  })

  it("resets editorFocusesPrimary before ModalParts runs initialFocus when session changes on a phone", async () => {
    phone = true
    const { rerender } = render(<ToolHarness session="s0" focusCommandAsPrimary />)
    await settle()

    await click(screen.getByRole("button", { name: "New" }))
    await settle()
    expect(document.activeElement).toBe(screen.getByLabelText("Command"))

    await click(screen.getByRole("button", { name: "Back to all tools" }))
    await settle()

    rerender(
      <ToolHarness
        session="s1"
        focusCommandAsPrimary
        items={SEED_TOOLS}
        initialSelectedKey="codex"
      />,
    )
    await settle()

    // With editorFocusesPrimary reset to false, Modal picks the first field (Name), not Command.
    expect(document.activeElement).toBe(screen.getByLabelText("Name"))
  })

  it("draws no row menu when itemMenu returns only empty groups", () => {
    render(
      <ListDetailDialog<Tool, string, ToolFilter>
        open
        onClose={vi.fn()}
        title="Tools"
        phoneEditTitle="Edit tool"
        phoneBackLabel="all tools"
        listLabel="Tools"
        items={SEED_TOOLS}
        itemKey={(item) => item.id}
        describeRow={(item) => ({
          title: item.name,
          emptyTitle: "Untitled tool",
          subtitle: item.command,
          modified: false,
        })}
        search={{
          label: "Search tools",
          match: () => true,
        }}
        emptyFilteredText={() => "No tools."}
        itemMenu={() => ({
          label: "Actions",
          sheetTitle: "Tool",
          groups: [{ heading: "Tool", items: [] }],
        })}
        renderDetail={(item, { primaryFocusRef }) => (
          <FormGroup layout="stacked" control="single" label="Name">
            {(field) => <Input {...field} ref={primaryFocusRef} value={item.name} readOnly />}
          </FormGroup>
        )}
        unsavedEdits={{ changes: 0, holder: "The tools have", leaves: [chip("config.toml")] }}
        onSave={vi.fn()}
        unchangedSaveReason="Nothing changed."
      />,
    )

    expect(screen.queryByRole("button", { name: "Actions" })).toBeNull()
    for (const el of screen.getAllByRole("row")) {
      expect(within(el).getAllByRole("gridcell")).toHaveLength(1)
    }
    const nameInput = screen.getByLabelText("Name")
    expect(nameInput.parentElement?.hasAttribute("data-form-control")).toBe(false)
    expect(nameInput.parentElement?.className).toBe("contents")
  })

  it("controller.selectAndFocus switches a phone from the list step to the edit step and focuses the primary field", async () => {
    phone = true
    const controller = { current: null as ListDetailHandle<string, ToolFilter> | null }
    render(<ToolHarness controllerRef={controller} />)
    await settle()
    expect(screen.getByRole("treegrid")).toBeTruthy()

    await act(async () => {
      controller.current?.selectAndFocus("aider")
    })
    await settle()

    expect(screen.getByRole("dialog", { name: "Edit tool" })).toBeTruthy()
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "aider")
    expect(document.activeElement).toBe(screen.getByLabelText("Name"))

    await click(screen.getByRole("button", { name: "Back to all tools" }))
    await settle()
    expect(document.activeElement).toBe(row("aider"))
  })

  it("omits the icon wrapper when describeRow returns icon: false", () => {
    render(
      <ListDetailDialog<Tool, string, ToolFilter>
        open
        onClose={vi.fn()}
        title="Tools"
        phoneEditTitle="Edit tool"
        phoneBackLabel="all tools"
        listLabel="Tools"
        items={SEED_TOOLS}
        itemKey={(item) => item.id}
        describeRow={(item) => ({
          icon: false,
          title: item.name,
          emptyTitle: "Untitled tool",
          subtitle: item.command,
          modified: false,
        })}
        search={{
          label: "Search tools",
          match: () => true,
        }}
        emptyFilteredText={() => "No tools."}
        renderDetail={(item) => <div>{item.name}</div>}
        unsavedEdits={{ changes: 0, holder: "The tools have", leaves: [chip("config.toml")] }}
        onSave={vi.fn()}
        unchangedSaveReason="Nothing changed."
      />,
    )

    const claudeRow = row("claude")
    expect(claudeRow.firstElementChild?.tagName).toBe("DIV")
  })

  it("moves focus to the target entry's primary field when jumping to a problem from the phone edit step", async () => {
    phone = true
    render(
      <ToolHarness
        changes={1}
        invalid
        problem={{
          key: "aider",
          message: prose`Tool ${chip("aider")} needs a command.`,
          showLabel: "Show the tool",
        }}
      />,
    )
    await settle()

    await click(entry("claude"))
    await settle()
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "claude")

    await click(screen.getByRole("button", { name: "Show the tool" }))
    await settle()

    expect(screen.getByLabelText("Name")).toHaveProperty("value", "aider")
    expect(document.activeElement).toBe(screen.getByLabelText("Name"))
  })

  it("renders search.placeholder and lets onAdd switch off an incompatible filter", async () => {
    render(<ToolHarness />)
    expect(screen.getByLabelText("Search tools").getAttribute("placeholder")).toBe(
      "Filter tools by name or command",
    )

    const filter = screen.getByRole("radiogroup", { name: "Show tools" })
    await click(within(filter).getByRole("radio", { name: /Shipped/ }))
    expect(listedNames()).toEqual(["claude", "codex"])

    await click(screen.getByRole("button", { name: "New" }))
    await settle()

    expect(within(filter).getByRole("radio", { name: /All/ }).getAttribute("aria-checked")).toBe(
      "true",
    )
    expect(row("Untitled tool").getAttribute("aria-selected")).toBe("true")
    expect(document.activeElement).toBe(screen.getByLabelText("Name"))
  })

  it("controller.selectAndFocus switches filter and clears search when requested", async () => {
    const controller = { current: null as ListDetailHandle<string, ToolFilter> | null }
    render(<ToolHarness controllerRef={controller} />)
    await settle()

    const filter = screen.getByRole("radiogroup", { name: "Show tools" })
    await click(within(filter).getByRole("radio", { name: /Shipped/ }))
    await act(async () => {
      fireEvent.change(screen.getByLabelText("Search tools"), { target: { value: "claude" } })
    })
    expect(listedNames()).toEqual(["claude"])

    await act(async () => {
      controller.current?.selectAndFocus("aider", { filter: "all", clearSearch: true })
    })
    await settle()

    expect(screen.getByLabelText("Search tools")).toHaveProperty("value", "")
    expect(within(filter).getByRole("radio", { name: /All/ }).getAttribute("aria-checked")).toBe(
      "true",
    )
    expect(row("aider").getAttribute("aria-selected")).toBe("true")
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "aider")
    expect(document.activeElement).toBe(screen.getByLabelText("Name"))
  })

  it("holds staleNotice while the dialog animates closed even when the prop clears", () => {
    const onKeepEditing = vi.fn()
    const onReload = vi.fn()
    const origGetAnimations = Element.prototype.getAnimations
    // Keep Base UI's dialog portal mounted while closing, as a real CSS fade does.
    Element.prototype.getAnimations = () => [{ finished: new Promise(() => {}) } as Animation]
    try {
      const { rerender } = render(
        <ToolHarness
          open
          stale={{
            message: "The tools changed after this dialog read them.",
            onKeepEditing,
            onReload,
          }}
        />,
      )
      expect(screen.getByRole("alert").textContent).toContain("changed after this dialog read them")

      rerender(<ToolHarness open={false} stale={null} />)
      const closingAlert = screen.getByRole("alert", { hidden: true })
      expect(closingAlert.textContent).toContain("changed after this dialog read them")
    } finally {
      Element.prototype.getAnimations = origGetAnimations
    }
  })

  it("supports omitting filters, onAdd, itemMenu, emptyState and unsavedEdits.setAside", async () => {
    const onClose = vi.fn()
    const { rerender } = render(
      <ListDetailDialog<Tool, string, ToolFilter>
        open
        onClose={onClose}
        title="Tools"
        phoneEditTitle="Edit tool"
        phoneBackLabel="all tools"
        listLabel="Tools"
        items={SEED_TOOLS}
        itemKey={(item) => item.id}
        describeRow={(item) => ({
          title: item.name,
          emptyTitle: "Untitled tool",
          subtitle: item.command,
          modified: false,
        })}
        search={{
          label: "Search tools",
          match: () => true,
        }}
        emptyFilteredText={() => "No tools to show."}
        renderDetail={(item, { primaryFocusRef }) => (
          <FormGroup layout="stacked" control="single" label="Name">
            {(field) => <Input {...field} ref={primaryFocusRef} value={item.name} readOnly />}
          </FormGroup>
        )}
        unsavedEdits={{ changes: 1, holder: "The tools have", leaves: [chip("config.toml")] }}
        onSave={vi.fn()}
        unchangedSaveReason="Nothing changed."
      />,
    )

    expect(screen.queryByRole("radiogroup")).toBeNull()
    expect(screen.queryByRole("button", { name: "New" })).toBeNull()
    expect(screen.queryByRole("button", { name: /^Actions for / })).toBeNull()

    // Without setAside, browser Back with unsaved changes asks to discard instead of closing.
    await act(async () => {
      openModals().at(-1)!.close()
    })
    expect(await screen.findByRole("dialog", { name: "Discard unsaved changes?" })).toBeTruthy()
    expect(onClose).not.toHaveBeenCalled()

    // Without emptyState, an empty list shows the compact emptyFilteredText rather than a page empty state.
    rerender(
      <ListDetailDialog<Tool, string, ToolFilter>
        open
        onClose={onClose}
        title="Tools"
        phoneEditTitle="Edit tool"
        phoneBackLabel="all tools"
        listLabel="Tools"
        items={[]}
        itemKey={(item) => item.id}
        describeRow={(item) => ({
          title: item.name,
          emptyTitle: "Untitled tool",
          subtitle: item.command,
          modified: false,
        })}
        search={{
          label: "Search tools",
          match: () => true,
        }}
        emptyFilteredText={() => "No tools to show."}
        renderDetail={(item) => <div>{item.name}</div>}
        unsavedEdits={{ changes: 0, holder: "The tools have", leaves: [chip("config.toml")] }}
        onSave={vi.fn()}
        unchangedSaveReason="Nothing changed."
      />,
    )
    expect(screen.getAllByText("No tools to show.").length).toBeGreaterThan(0)
    expect(screen.queryByRole("button", { name: "New" })).toBeNull()
  })

  it("shows FailedLoad with Retry when loadError is set and reseeds when the load succeeds", async () => {
    const onRetry = vi.fn()
    const { rerender } = render(
      <ToolHarness
        items={[]}
        changes={0}
        loadError={{
          message: "Could not load the tools.",
          saveDisabledReason: "The tools could not be loaded.",
          onRetry,
        }}
      />,
    )
    await settle()

    expect(screen.getByText("Could not load the tools.")).toBeTruthy()
    expect(screen.queryByRole("treegrid")).toBeNull()
    expect(screen.getByRole("button", { name: "Save" })).toHaveProperty("disabled", true)
    expect(screen.getByRole("button", { name: "Close" })).toBeTruthy()

    await click(screen.getByRole("button", { name: "Retry" }))
    expect(onRetry).toHaveBeenCalledTimes(1)

    rerender(<ToolHarness items={SEED_TOOLS} changes={0} loadError={null} />)
    await settle()
    expect(row("claude").getAttribute("aria-selected")).toBe("true")
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "claude")
  })

  it("marks the modal and Save button busy while saving and locks list, menu, notice and detail actions", async () => {
    const onClose = vi.fn()
    const onKeep = vi.fn()
    const onReload = vi.fn()
    render(
      <ToolHarness
        changes={1}
        saving
        onClose={onClose}
        stale={{
          message: "The tools changed after this dialog read them.",
          onKeepEditing: onKeep,
          onReload,
        }}
      />,
    )
    await settle()

    const saveBtn = screen.getByRole("button", { name: "Save" })
    expect(saveBtn.getAttribute("aria-disabled")).toBe("true")
    expect(screen.getByRole("button", { name: "New" })).toHaveProperty("disabled", true)
    expect(screen.getByLabelText("Search tools")).toHaveProperty("disabled", true)
    expect(screen.getByRole("button", { name: "Actions for claude" })).toHaveProperty(
      "disabled",
      true,
    )
    const reloadBtn = screen.getByRole("button", { name: "Reload tools" })
    const keepBtn = screen.getByRole("button", { name: "Keep editing" })
    expect(reloadBtn.matches(":disabled")).toBe(true)
    expect(keepBtn.matches(":disabled")).toBe(true)

    await click(reloadBtn)
    await click(keepBtn)
    await click(entry("aider"))
    expect(row("claude").getAttribute("aria-selected")).toBe("true")

    await click(screen.getByRole("button", { name: "Cancel" }))
    expect(onClose).not.toHaveBeenCalled()
    expect(onKeep).not.toHaveBeenCalled()
    expect(onReload).not.toHaveBeenCalled()
  })

  it("keeps the bottom bar's Delete… unavailable and out of the Tab order while saving", async () => {
    render(<ToolHarness changes={1} saving initialSelectedKey="aider" />)
    await settle()

    const footer = document.querySelector<HTMLElement>('[data-slot="modal-footer"]')!
    const deleteButton = within(footer).getByRole("button", { name: "Delete…" })
    expect(deleteButton).toHaveProperty("disabled", true)
    expect(deleteButton.parentElement?.hasAttribute("tabindex")).toBe(false)
  })

  it("moves the focus from Delete… to Cancel when a save starts while Delete… has it", async () => {
    const { rerender } = render(<ToolHarness changes={1} initialSelectedKey="aider" />)
    await settle()
    const footer = document.querySelector<HTMLElement>('[data-slot="modal-footer"]')!
    act(() => within(footer).getByRole("button", { name: "Delete…" }).focus())

    rerender(<ToolHarness changes={1} saving initialSelectedKey="aider" />)
    await settle()
    expect(document.activeElement).toBe(within(footer).getByRole("button", { name: "Cancel" }))
  })

  it("renders extraNotice and preserves focus on an autofocused action inside it", async () => {
    const onKeep = vi.fn()
    render(
      <ToolHarness
        extraNotice={
          <Notice
            shape="box"
            tone="danger"
            icon={TriangleAlert}
            actions={[
              { label: "Keep editing", look: "default", autoFocus: true, onSelect: onKeep },
            ]}
          >
            Another device is driving an affected agent.
          </Notice>
        }
      />,
    )

    const notice = screen.getByRole("alert")
    expect(notice.textContent).toContain("Another device is driving")
    const keep = screen.getByRole("button", { name: "Keep editing" })
    await settle()
    expect(document.activeElement).toBe(keep)
    await click(keep)
    expect(onKeep).toHaveBeenCalledTimes(1)
  })

  it("hides the bottom problem line while on screen when problem.hideWhenOnScreen is set", async () => {
    const problem = {
      key: "aider",
      message: prose`Tool ${chip("aider")} needs a command.`,
      showLabel: "Show the tool",
      hideWhenOnScreen: true,
    }
    render(<ToolHarness changes={1} invalid problem={problem} />)
    await settle()

    // claude is selected, so aider's problem is off screen and shown with the jump button.
    expect(screen.getByText(/needs a command/)).toBeTruthy()
    await click(screen.getByRole("button", { name: "Show the tool" }))
    await settle()

    // Now aider is on screen: bottom problem line is hidden because inline field errors speak for it.
    expect(row("aider").getAttribute("aria-selected")).toBe("true")
    expect(screen.queryByText(/needs a command/)).toBeNull()
  })

  it("reports activeKey via onActiveKeyChange and controller.activeKey on desktop and phone", async () => {
    const seen: (string | null)[] = []
    const controller = { current: null as ListDetailHandle<string, ToolFilter> | null }
    const { unmount } = render(
      <ToolHarness controllerRef={controller} onActiveKeyChange={(key) => seen.push(key)} />,
    )
    await settle()
    expect(seen.at(-1)).toBe("claude")
    expect(controller.current?.activeKey()).toBe("claude")

    await click(entry("aider"))
    await settle()
    expect(seen.at(-1)).toBe("aider")
    expect(controller.current?.activeKey()).toBe("aider")
    unmount()

    phone = true
    const phoneSeen: (string | null)[] = []
    const phoneController = { current: null as ListDetailHandle<string, ToolFilter> | null }
    render(
      <ToolHarness
        controllerRef={phoneController}
        onActiveKeyChange={(key) => phoneSeen.push(key)}
      />,
    )
    await settle()
    expect(phoneSeen.at(-1)).toBeNull()
    expect(phoneController.current?.activeKey()).toBeNull()

    await click(entry("codex"))
    await settle()
    expect(phoneSeen.at(-1)).toBe("codex")
    expect(phoneController.current?.activeKey()).toBe("codex")
  })

  it("restores focus inside the dialog after cancelling a menu-opened confirm, dismissing a notice, or reloading", async () => {
    const { rerender } = render(<ToolHarness />)
    await settle()

    // 1. Cancel sibling Delete confirm opened from the ⋯ menu -> focus returns to ⋯ trigger, not document.body.
    await click(entry("aider"))
    const actionsBtn = screen.getByRole("button", { name: "Actions for aider" })
    actionsBtn.focus()
    await click(actionsBtn)
    const deleteItem = await screen.findByRole("menuitem", { name: "Delete…" })
    deleteItem.focus()
    await click(deleteItem)
    const confirm = await screen.findByRole("dialog", { name: "Delete this tool?" })
    const cancel = within(confirm).getByRole("button", { name: "Cancel" })
    await waitFor(() => expect(document.activeElement).toBe(cancel))
    await click(cancel)
    await settle()
    expect(document.activeElement).toBe(actionsBtn)

    // 2. Dismissing StaleSaveNotice ("Keep editing") moves focus off the unmounted button back into the dialog.
    const onKeep = vi.fn()
    const onReload = vi.fn()
    rerender(
      <ToolHarness
        session="s0"
        stale={{
          message: "The tools changed.",
          onKeepEditing: onKeep,
          onReload,
        }}
      />,
    )
    const keepBtn = screen.getByRole("button", { name: "Keep editing" })
    keepBtn.focus()
    expect(document.activeElement).toBe(keepBtn)
    rerender(<ToolHarness session="s0" stale={null} />)
    await settle()
    expect(document.activeElement).not.toBe(document.body)
    expect(document.activeElement).toBe(screen.getByLabelText("Name"))

    // 3. Reloading via StaleSaveNotice (session change + notice clear) on desktop focuses Search, not document.body.
    rerender(
      <ToolHarness
        session="s0"
        stale={{
          message: "The tools changed.",
          onKeepEditing: onKeep,
          onReload,
        }}
      />,
    )
    const reloadBtn = screen.getByRole("button", { name: "Reload tools" })
    reloadBtn.focus()
    expect(document.activeElement).toBe(reloadBtn)
    rerender(<ToolHarness session="s1" stale={null} />)
    await settle()
    expect(document.activeElement).toBe(screen.getByLabelText("Search tools"))

    // 4. Dismissing extraNotice ("Keep editing") restores focus inside the dialog, not document.body.
    rerender(
      <ToolHarness
        session="s1"
        extraNotice={
          <Notice
            shape="box"
            tone="danger"
            icon={TriangleAlert}
            actions={[{ label: "Keep editing", look: "default", autoFocus: true, onSelect: onKeep }]}
          >
            Another device is driving an agent.
          </Notice>
        }
      />,
    )
    const extraKeep = screen.getByRole("button", { name: "Keep editing" })
    extraKeep.focus()
    expect(document.activeElement).toBe(extraKeep)
    rerender(<ToolHarness session="s1" extraNotice={null} />)
    await settle()
    expect(document.activeElement).toBe(screen.getByLabelText("Name"))
  })

  it("returns focus to the row's menu button each time a confirmation it opened closes", async () => {
    const controller = { current: null as ListDetailHandle<string, ToolFilter> | null }
    render(<ToolHarness controllerRef={controller} />)
    await settle()

    const trigger = screen.getByRole("button", { name: "Actions for aider" })
    for (let round = 0; round < 2; round += 1) {
      trigger.focus()
      await click(trigger)
      await click(await screen.findByRole("menuitem", { name: "Delete…" }))
      const confirm = await screen.findByRole("dialog", { name: "Delete this tool?" })
      const cancel = within(confirm).getByRole("button", { name: "Cancel" })
      await waitFor(() => expect(document.activeElement).toBe(cancel))
      // Base UI may ask for the target while the confirmation is still open.
      expect(controller.current?.menuFocusTarget()).toBe(trigger)
      await click(cancel)
      await settle()
      expect(document.activeElement).toBe(trigger)
    }
    expect(row("claude").getAttribute("aria-selected")).toBe("true")
  })

  it("resets the desktop detail pane scroll position when switching entries or reloading", async () => {
    const { rerender } = render(<ToolHarness session="s0" />)
    await settle()

    const pane = document.querySelector<HTMLElement>('[data-slot="list-detail-pane"]')
    expect(pane).toBeTruthy()
    pane!.scrollTop = 240
    expect(pane!.scrollTop).toBe(240)

    // Switching to another entry resets scroll to top.
    await click(entry("codex"))
    expect(pane!.scrollTop).toBe(0)

    // Reloading the session also resets scroll to top even when the first entry stays selected.
    await click(entry("claude"))
    pane!.scrollTop = 180
    rerender(<ToolHarness session="s1" />)
    await settle()
    expect(pane!.scrollTop).toBe(0)
  })
})
