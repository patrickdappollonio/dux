// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react"

import { registerPaneCover, resetPaneCovers, rowKeyOfTerminalRow } from "@/lib/paneCover"
import type { TerminalView } from "@/lib/types"

const selectTerminalMock = vi.fn()
const reorderTerminalRowMock = vi.fn()
const openDeleteTerminalMock = vi.fn()
const openForceStopClosingMock = vi.fn()
const addTerminalRowTabMock = vi.fn()
// The real strip, with its props captured: jsdom has no rects, so a drag's
// drop cannot be computed here (SortableStrip.test.tsx covers that part).
let sortableProps: {
  ids: string[]
  onReorder: (next: string[]) => void
  disabled?: boolean
} | null = null
vi.mock("@/components/SortableStrip", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/components/SortableStrip")>()
  return {
    ...actual,
    SortableStrip: (props: Parameters<typeof actual.SortableStrip>[0]) => {
      sortableProps = props
      return actual.SortableStrip(props)
    },
  }
})
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    selectTerminal: (...args: unknown[]) => selectTerminalMock(...args),
    reorderTerminalRow: (...args: unknown[]) => reorderTerminalRowMock(...args),
    openDeleteTerminal: (...args: unknown[]) => openDeleteTerminalMock(...args),
    openForceStopClosing: (...args: unknown[]) => openForceStopClosingMock(...args),
    addTerminalRowTab: (...args: unknown[]) => addTerminalRowTabMock(...args),
  }
})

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
const { TerminalRowStrip } = await import("./TerminalRowStrip")

const owner = { kind: "project", projectId: "p1" } as const

function tab(id: string, index: number, count: number): TerminalView {
  return {
    id,
    owner: { kind: "project", project_id: "p1" },
    label: `Terminal ${index + 1}`,
    has_output: true,
    working: false,
    typing: false,
    foreground_cmd: null,
    sort_order: 0,
    created_at: "",
    updated_at: "",
    list_after: null,
    row: { id: "trow-1", tab_index: index, tab_count: count },
  }
}

function strip(tabs: TerminalView[], active = tabs[0].id, maxTabs = 20) {
  return (
    <TerminalRowStrip
      rowId="trow-1"
      owner={owner}
      tabs={tabs}
      activeTerminal={active}
      maxTabs={maxTabs}
    />
  )
}

beforeEach(() => {
  selectTerminalMock.mockClear()
  reorderTerminalRowMock.mockClear()
  openDeleteTerminalMock.mockClear()
  addTerminalRowTabMock.mockClear()
  sortableProps = null
})

afterEach(() => {
  cleanup()
  resetPaneCovers()
})

describe("TerminalRowStrip", () => {
  it("draws the row's tabs in order and opens a pressed one", () => {
    render(strip([tab("a", 0, 2), tab("b", 1, 2)]))
    const pills = screen.getAllByRole("tab")
    expect(pills.map((p) => p.textContent)).toEqual(["Terminal 1", "Terminal 2"])
    expect(pills[0].getAttribute("aria-selected")).toBe("true")
    fireEvent.click(pills[1])
    expect(selectTerminalMock).toHaveBeenCalledWith("b", owner)
  })

  it("adds a shell to this row from its +", () => {
    render(strip([tab("a", 0, 1)]))
    fireEvent.click(screen.getByLabelText("New terminal tab"))
    expect(addTerminalRowTabMock).toHaveBeenCalledWith("trow-1", owner)
  })

  it("loads the + while its add is out, and rests it once dux answered", async () => {
    const actual = await vi.importActual<typeof import("@/lib/store")>("@/lib/store")
    let fail: (e: Error) => void = () => {}
    vi.stubGlobal(
      "fetch",
      vi.fn((url: unknown) =>
        String(url).includes("/terminal-rows/")
          ? new Promise((_, reject) => (fail = reject))
          : Promise.reject(new Error("offline test")),
      ),
    )
    addTerminalRowTabMock.mockImplementationOnce((rowId: string, to: typeof owner) =>
      actual.addTerminalRowTab(rowId, to),
    )
    render(strip([tab("a", 0, 1)]))
    const plus = screen.getByLabelText("New terminal tab")
    fireEvent.click(plus)
    await vi.waitFor(() => expect(plus.getAttribute("aria-busy")).toBe("true"))

    fail(new Error("offline test"))
    await vi.waitFor(() => expect(plus.getAttribute("aria-busy")).toBeNull())
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.reject(new Error("offline test"))),
    )
  })

  it("turns the + off once the row holds as many tabs as an agent may", () => {
    render(strip([tab("a", 0, 2), tab("b", 1, 2)], "a", 2))
    expect(screen.getByLabelText("New terminal tab")).toHaveProperty("disabled", true)
  })

  it("hands a drag's new order to the row", () => {
    render(strip([tab("a", 0, 2), tab("b", 1, 2)]))
    expect(sortableProps?.ids).toEqual(["a", "b"])
    sortableProps?.onReorder(["b", "a"])
    expect(reorderTerminalRowMock).toHaveBeenCalledWith("trow-1", ["b", "a"])
  })

  it("asks before closing a tab, from its menu or a middle click", async () => {
    render(strip([tab("a", 0, 2), tab("b", 1, 2)]))
    fireEvent.click(screen.getAllByLabelText("Terminal actions")[1])
    const menu = within(await screen.findByRole("menu"))
    fireEvent.click(menu.getByText("Close terminal…"))
    expect(openDeleteTerminalMock).toHaveBeenCalledWith("b")

    openDeleteTerminalMock.mockClear()
    const first = screen.getAllByRole("tab")[0]
    const press = new MouseEvent("mousedown", { bubbles: true, cancelable: true, button: 1 })
    first.dispatchEvent(press)
    expect(press.defaultPrevented).toBe(true)
    fireEvent(first, new MouseEvent("auxclick", { bubbles: true, button: 1 }))
    expect(openDeleteTerminalMock).toHaveBeenCalledWith("a")
    expect(selectTerminalMock).not.toHaveBeenCalled()
  })
})

describe("TerminalRowStrip on a row this device does not drive", () => {
  it.each(["other", "nobody", "pending"] as const)(
    "turns off the +, the reorder, every tab's Close and the middle click while the row's answer is %s",
    async (driver) => {
      registerPaneCover("a", driver === "pending" ? "spinner" : "card", {
        row: rowKeyOfTerminalRow("trow-1"),
        driver,
      })
      render(strip([tab("a", 0, 2), tab("b", 1, 2)]))
      expect(screen.getByLabelText("New terminal tab")).toHaveProperty("disabled", true)
      expect(sortableProps?.disabled).toBe(true)
      fireEvent(screen.getAllByRole("tab")[1], new MouseEvent("auxclick", { bubbles: true, button: 1 }))
      expect(openDeleteTerminalMock).not.toHaveBeenCalled()
      fireEvent.click(screen.getAllByLabelText("Terminal actions")[1])
      const menu = within(await screen.findByRole("menu"))
      const close = menu.getByText("Close terminal…").closest("[role='menuitem']")
      expect(close?.getAttribute("aria-disabled")).toBe("true")
    },
  )

  it("still opens another tab of the row, which changes nothing", () => {
    registerPaneCover("a", "card", { row: rowKeyOfTerminalRow("trow-1"), driver: "other" })
    render(strip([tab("a", 0, 2), tab("b", 1, 2)]))
    fireEvent.click(screen.getAllByRole("tab")[1])
    expect(selectTerminalMock).toHaveBeenCalledWith("b", owner)
  })
})

describe("TerminalRowStrip with a tab closing", () => {
  const closing = {
    id: "c1",
    owner: { kind: "project", project_id: "p1" },
    label: "Terminal 7",
    sort_order: 0,
    created_at: "",
    updated_at: "",
    foreground_cmd: null,
    row: { id: "trow-1", open_tabs_before: 1 },
  } as const

  // The server refuses a tab in a row whose every tab is closing.
  it("turns the + off on a row whose every tab is closing, saying the row is closing", async () => {
    render(
      <TerminalRowStrip
        rowId="trow-1"
        owner={owner}
        tabs={[]}
        closing={[{ ...closing, row: { id: "trow-1", open_tabs_before: 0 } }]}
        activeTerminal="c1"
      />,
    )
    const plus = screen.getByLabelText("New terminal tab")
    expect(plus).toHaveProperty("disabled", true)
    fireEvent.click(plus.parentElement!)
    expect(await screen.findByText("This terminal is closing, so no tab can be added to it")).toBeTruthy()
  })

  it("draws it in the place it was closed from, and a middle click asks to force-stop it", () => {
    openForceStopClosingMock.mockClear()
    render(
      <TerminalRowStrip
        rowId="trow-1"
        owner={owner}
        tabs={[tab("a", 0, 2), tab("b", 1, 2)]}
        closing={[closing]}
        activeTerminal="a"
      />,
    )
    expect(screen.getAllByRole("tab").map((t) => t.textContent)).toEqual([
      "Terminal 1",
      "◌Terminal 7Closing",
      "Terminal 2",
    ])
    fireEvent(
      screen.getAllByRole("tab")[1],
      new MouseEvent("auxclick", { bubbles: true, cancelable: true, button: 1 }),
    )
    expect(openForceStopClosingMock).toHaveBeenCalledWith({ kind: "terminal", terminalId: "c1" })
    expect(openDeleteTerminalMock).not.toHaveBeenCalled()
  })

  it("disables its Force stop… and says why while another device drives the row", async () => {
    openForceStopClosingMock.mockClear()
    registerPaneCover("a", "card", { row: rowKeyOfTerminalRow("trow-1"), driver: "other" })
    render(
      <TerminalRowStrip
        rowId="trow-1"
        owner={owner}
        tabs={[tab("a", 0, 1)]}
        closing={[closing]}
        activeTerminal="a"
      />,
    )
    fireEvent.click(within(screen.getAllByRole("tab")[1]).getByLabelText("Terminal actions"))
    const menu = within(await screen.findByRole("menu"))
    expect(menu.getByText(/active on another device/i)).toBeTruthy()
    expect(menu.getByText("Force stop…").closest("[role='menuitem']")?.getAttribute("aria-disabled")).toBe("true")
    fireEvent.click(menu.getByText("Force stop…"))
    expect(openForceStopClosingMock).not.toHaveBeenCalled()
  })
})
