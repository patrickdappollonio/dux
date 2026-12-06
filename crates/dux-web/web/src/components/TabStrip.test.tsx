// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react"

import { TabPill, TabStrip, TabStripButton } from "./TabStrip"

afterEach(cleanup)

function strip(onSelect = vi.fn(), pillProps: Record<string, unknown> = {}) {
  return render(
    <TabStrip label="Things" besidePaneDivider={false} trailing={<TabStripButton aria-label="Add" />}>
      <TabPill
        active
        onSelect={onSelect}
        icon={null}
        label="one"
        trailing={<button type="button">Close one</button>}
        {...pillProps}
      />
      <TabPill active={false} onSelect={vi.fn()} icon={null} label="two" />
    </TabStrip>,
  )
}

describe("TabStrip", () => {
  it("names a horizontal tab list of the pills, and keeps the trailing controls out of the element that scrolls it", () => {
    strip()
    const list = screen.getByRole("tablist", { name: "Things" })
    expect(list.getAttribute("aria-orientation")).toBe("horizontal")
    expect(within(list).getAllByRole("tab")).toHaveLength(2)
    const scroller = list.parentElement as HTMLElement
    expect(scroller.className).toContain("overflow-x-auto")
    expect(scroller.contains(screen.getByRole("button", { name: "Add" }))).toBe(false)
  })
})

describe("TabStripButton", () => {
  // The strip's pills and their ⋯ neither move when pressed, nor fill while
  // their menu is open, nor draw the family's ring on focus; the strip's
  // buttons match them, and their hover fills the whole box.
  it("takes no pressed nudge, no fill while its menu is open, no family ring and no clipped fill", () => {
    strip()
    const classes = screen.getByRole("button", { name: "Add" }).className.split(/\s+/)
    for (const unwanted of [
      "active:not-aria-[haspopup]:translate-y-px",
      "aria-expanded:bg-muted",
      "data-[popup-open]:bg-muted",
      "focus-visible:ring-3",
      "transition-all",
      "border",
    ]) {
      expect(classes, unwanted).not.toContain(unwanted)
    }
  })
})

describe("TabPill", () => {
  it("selects on Enter or Space on the pill, and leaves a control inside it its own keys", () => {
    const onSelect = vi.fn()
    strip(onSelect)
    const [pill] = screen.getAllByRole("tab")
    // A key that is not cancelled goes on to press the focused button.
    expect(fireEvent.keyDown(screen.getByText("Close one"), { key: "Enter" })).toBe(true)
    expect(fireEvent.keyDown(screen.getByText("Close one"), { key: " " })).toBe(true)
    expect(onSelect).not.toHaveBeenCalled()
    fireEvent.keyDown(pill, { key: "Enter" })
    fireEvent.keyDown(pill, { key: " " })
    expect(onSelect).toHaveBeenCalledTimes(2)
  })

  it("walks the pills with the arrow keys", () => {
    strip()
    const [one, two] = screen.getAllByRole("tab")
    act(() => one.focus())
    fireEvent.keyDown(one, { key: "ArrowRight" })
    expect(document.activeElement).toBe(two)
  })

  it("runs a caller's handler beside the drag's listener of the same name, never instead of it", () => {
    const drag = vi.fn()
    const theirs = vi.fn()
    strip(vi.fn(), {
      sort: { setNodeRef: () => {}, style: {}, isDragging: false, listeners: { onMouseDown: drag } },
      onMouseDown: theirs,
    })
    fireEvent.mouseDown(screen.getAllByRole("tab")[0])
    expect(drag).toHaveBeenCalledTimes(1)
    expect(theirs).toHaveBeenCalledTimes(1)
  })

  it("refuses to render outside a TabStrip", () => {
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {})
    try {
      expect(() => render(<TabPill active onSelect={() => {}} icon={null} label="lost" />)).toThrow(
        /inside a TabStrip/,
      )
    } finally {
      quiet.mockRestore()
    }
  })
})
