// @vitest-environment jsdom
import { useRef, useState } from "react"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react"
import type { DragEndEvent } from "@dnd-kit/core"
import { Copy, RotateCcw, Trash2, Wrench } from "lucide-react"

import { InlineCode } from "@/components/ui/inline-code"
import { Input } from "@/components/ui/input"
import { FormGroup } from "@/components/ui/form-group"
import { Modal } from "@/components/modal"
import { ProviderIcon } from "@/components/ProviderIcon"
import { chip, prose } from "@/lib/prose"
import type { ProviderMark } from "@/lib/providerMark"

const dragEndHandlers: ((event: DragEndEvent) => void)[] = []
const useSortableCalls = vi.fn()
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
      listeners: {},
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
  initial?: Tool[]
  loading?: boolean
  changes?: number
  invalid?: boolean
  problem?: { key: string; message: ReturnType<typeof prose>; showLabel: string } | null
  pinnedKey?: string | null
  stale?: { message: string; onKeepEditing: () => void; onReload: () => void } | null
  reorderable?: boolean
  session?: string
  initialSelectedKey?: string | null
  onSave?: (activeKey: string | null) => void
  onClose?: (reason: string) => void
  onSetAside?: (activeKey: string | null) => void
  onReorder?: (activeKey: string, overKey: string) => void
  onReset?: (id: string) => void
}

function ToolHarness({
  initial = SEED_TOOLS,
  loading = false,
  changes: fixedChanges,
  invalid = false,
  problem = null,
  pinnedKey = null,
  stale = null,
  reorderable = false,
  session = "s0",
  initialSelectedKey = null,
  onSave = vi.fn(),
  onClose = vi.fn(),
  onSetAside,
  onReorder,
  onReset = vi.fn(),
}: HarnessProps) {
  const [items, setItems] = useState<Tool[]>(initial)
  const [nextId, setNextId] = useState(1)
  const [deleteId, setDeleteId] = useState<string | null>(null)
  const deleted = useRef(false)
  const controller = useRef<ListDetailHandle<string, ToolFilter>>(null)

  const dirtyCount = fixedChanges ?? items.filter((item) => item.modified).length
  const deleting = items.find((item) => item.id === deleteId) ?? null

  return (
    <>
      <ListDetailDialog<Tool, string, ToolFilter>
        open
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
        emptyFilteredText={({ needle, filter }) =>
          needle !== ""
            ? "No tool matches the search."
            : filter === "custom"
              ? "No custom tools yet."
              : "No shipped tools."
        }
        emptyState={{
          icon: <Wrench />,
          title: "No tools yet",
          description: "Add a command-line tool to run here.",
          actionLabel: "New tool",
        }}
        onAdd={({ filter }) => {
          const id = `new-${nextId}`
          setNextId((n) => n + 1)
          const origin = filter === "shipped" ? "custom" : "custom"
          setItems((prev) => [
            ...prev,
            { id, name: "", command: "", origin, mark: null, modified: true },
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
            [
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
            [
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
          ],
        })}
        renderDetail={(item, { menu, primaryFocusRef, problemId }) => (
          <div className="flex flex-col gap-3">
            <FormGroup
              layout="stacked"
              control="single"
              label="Name"
              after={menu}
              invalid={problem?.key === item.id}
              describedBy={problem?.key === item.id ? problemId : undefined}
            >
              {(field) => (
                <Input
                  {...field}
                  ref={primaryFocusRef}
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
          if (!deleted.current) return true
          deleted.current = false
          return controller.current?.listFocusTarget() ?? true
        }}
      />
    </>
  )
}

function listedNames(): string[] {
  return screen
    .getAllByRole("option")
    .map((r) => r.querySelector(".font-medium")?.textContent ?? "(missing)")
}

function row(name: string): HTMLElement {
  const found = screen
    .getAllByRole("option")
    .find((r) => r.querySelector(".font-medium")?.textContent === name)
  if (!found) throw new Error(`no row ${name}`)
  return found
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
    expect(screen.queryByRole("listbox")).toBeNull()
    expect(screen.getByRole("button", { name: "Save" })).toHaveProperty("disabled", true)
  })
})

describe("ListDetailDialog selection, New and per-entry menu", () => {
  it("selects on click and moves selection with arrow keys", async () => {
    render(<ToolHarness />)
    await settle()

    await click(row("codex"))
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "codex")
    expect(row("codex").getAttribute("aria-selected")).toBe("true")

    await press(row("codex"), "ArrowDown")
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "aider")
    expect(document.activeElement).toBe(row("aider"))

    await press(row("aider"), "Home")
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "claude")
    expect(document.activeElement).toBe(row("claude"))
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
    await click(row("aider"))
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
    await click(screen.getByRole("button", { name: "Show the tool" }))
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
    await click(row("codex"))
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

    await click(row("codex"))
    await settle()
    expect(screen.getByRole("dialog", { name: "Edit tool" })).toBeTruthy()
    expect(screen.getByLabelText("Name")).toHaveProperty("value", "codex")
    expect(screen.queryByRole("listbox")).toBeNull()

    await click(screen.getByRole("button", { name: "Back to all tools" }))
    await settle()
    expect(screen.getByRole("listbox")).toBeTruthy()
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
    expect(screen.getByRole("listbox")).toBeTruthy()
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
