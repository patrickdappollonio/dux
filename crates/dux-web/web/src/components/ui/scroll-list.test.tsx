// @vitest-environment jsdom
import { readFileSync } from "node:fs"
import { resolve } from "node:path"
import type * as React from "react"
import { createPortal } from "react-dom"
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react"
import { afterEach, describe, expect, it, vi } from "vitest"

import {
  ScrollList,
  ScrollListGridRow,
  ScrollListRows,
  scrollListMoveTarget,
} from "@/components/ui/scroll-list"

// jsdom does no layout, so a test sets the numbers a browser would report.
function setMetrics(el: HTMLElement, m: { scrollTop: number; scrollHeight: number; clientHeight: number }) {
  Object.defineProperty(el, "scrollHeight", { configurable: true, value: m.scrollHeight })
  Object.defineProperty(el, "clientHeight", { configurable: true, value: m.clientHeight })
  el.scrollTop = m.scrollTop
}

function scrollTo(el: HTMLElement, scrollTop: number) {
  setMetrics(el, { scrollTop, scrollHeight: 1000, clientHeight: 400 })
  act(() => {
    el.dispatchEvent(new Event("scroll"))
  })
}

const edges = (el: HTMLElement) => ({
  fades: el.hasAttribute("data-scroll-list-fade"),
  above: el.hasAttribute("data-more-above"),
  below: el.hasAttribute("data-more-below"),
})

afterEach(cleanup)

describe("ScrollList with its own box", () => {
  it("shows the end shadow while more is below, the start one once scrolled, none when it fits", () => {
    const { container } = render(
      <ScrollList scroll="own" height="fill" scrollbar="hidden">
        <div>row</div>
      </ScrollList>,
    )
    const box = container.firstElementChild as HTMLElement
    expect(edges(box)).toEqual({ fades: true, above: false, below: false })

    scrollTo(box, 0)
    expect(edges(box)).toEqual({ fades: true, above: false, below: true })
    scrollTo(box, 300)
    expect(edges(box)).toEqual({ fades: true, above: true, below: true })
    scrollTo(box, 600)
    expect(edges(box)).toEqual({ fades: true, above: true, below: false })

    setMetrics(box, { scrollTop: 0, scrollHeight: 400, clientHeight: 400 })
    act(() => {
      box.dispatchEvent(new Event("scroll"))
    })
    expect(edges(box)).toEqual({ fades: true, above: false, below: false })
  })

  it("hands the scrolling box to the caller", () => {
    const scrollerRef = vi.fn()
    const { container } = render(
      <ScrollList scroll="own" height="fill" scrollbar="hidden" scrollerRef={scrollerRef}>
        <div>row</div>
      </ScrollList>,
    )
    expect(scrollerRef).toHaveBeenCalledWith(container.firstElementChild)
  })
})

describe("ScrollList inside a scrolling box it does not own", () => {
  it("puts the shadows on a modal's body, and takes them away when it leaves", () => {
    function Body({ list }: { list: boolean }) {
      return (
        <div data-slot="modal-body" data-testid="body">
          {list ? (
            <ScrollList scroll="enclosing">
              <div>row</div>
            </ScrollList>
          ) : (
            <p>an editor</p>
          )}
        </div>
      )
    }
    const { rerender } = render(<Body list />)
    const body = screen.getByTestId("body")
    scrollTo(body, 300)
    expect(edges(body)).toEqual({ fades: true, above: true, below: true })

    rerender(<Body list={false} />)
    expect(edges(body)).toEqual({ fades: false, above: false, below: false })
  })

  it("puts them on the scroll area a modal body scrolls in, or the one the list sits in", () => {
    render(
      <div data-slot="scroll-area-viewport" data-testid="modal-viewport">
        <div data-slot="modal-body">
          <ScrollList scroll="enclosing">
            <div>row</div>
          </ScrollList>
        </div>
      </div>,
    )
    const viewport = screen.getByTestId("modal-viewport")
    scrollTo(viewport, 600)
    expect(edges(viewport)).toEqual({ fades: true, above: true, below: false })
    cleanup()

    render(
      <div data-slot="modal-body" data-testid="body">
        <div data-slot="scroll-area-viewport" data-testid="own-viewport">
          <ScrollList scroll="enclosing">
            <div>row</div>
          </ScrollList>
        </div>
      </div>,
    )
    const own = screen.getByTestId("own-viewport")
    scrollTo(own, 0)
    expect(edges(own)).toEqual({ fades: true, above: false, below: true })
    expect(edges(screen.getByTestId("body")).fades).toBe(false)
  })
})

describe("ScrollList enclosing, where the box is and who shares it", () => {
  it("keeps a shared box's shadow until the last list on it goes", () => {
    function Box({ first, second }: { first: boolean; second: boolean }) {
      return (
        <div data-slot="modal-body" data-testid="body">
          {first ? <ScrollList scroll="enclosing">one</ScrollList> : null}
          {second ? <ScrollList scroll="enclosing">two</ScrollList> : null}
        </div>
      )
    }
    const { rerender } = render(<Box first second />)
    const body = screen.getByTestId("body")
    scrollTo(body, 300)
    rerender(<Box first={false} second />)
    expect(edges(body)).toEqual({ fades: true, above: true, below: true })
    rerender(<Box first={false} second={false} />)
    expect(edges(body)).toEqual({ fades: false, above: false, below: false })
  })

  it("leaves a modal body alone when the list sits in a list box that scrolls", () => {
    render(
      <div data-slot="modal-body" data-testid="body">
        <ScrollList scroll="own" height="fill" scrollbar="native">
          <ScrollList scroll="enclosing">row</ScrollList>
        </ScrollList>
      </div>,
    )
    expect(edges(screen.getByTestId("body")).fades).toBe(false)
  })

  it("shadows any other box that scrolls, in the way", () => {
    render(
      <div data-slot="modal-body" data-testid="body">
        <div style={{ overflowY: "auto" }} data-testid="other">
          <ScrollList scroll="enclosing">row</ScrollList>
        </div>
      </div>,
    )
    const other = screen.getByTestId("other")
    scrollTo(other, 600)
    expect(edges(other)).toEqual({ fades: true, above: true, below: false })
    expect(edges(screen.getByTestId("body")).fades).toBe(false)
  })

  it("says so when nothing around it scrolls", () => {
    const error = vi.spyOn(console, "error").mockImplementation(() => {})
    render(<ScrollList scroll="enclosing">row</ScrollList>)
    expect(error).toHaveBeenCalledWith(expect.stringContaining("no scrolling ancestor"))
    error.mockRestore()
  })
})

describe("the shadow leaves a scrollbar whole", () => {
  const withScrollbar = (el: HTMLElement) => {
    Object.defineProperty(el, "offsetWidth", { configurable: true, value: 215 })
    Object.defineProperty(el, "clientWidth", { configurable: true, value: 200 })
    scrollTo(el, 0)
  }

  it("tells the stylesheet how wide the scrollbar of the box is, own or enclosing", () => {
    const { container } = render(
      <ScrollList scroll="own" height="fill" scrollbar="native">
        row
      </ScrollList>,
    )
    const own = container.firstElementChild as HTMLElement
    expect(own.style.getPropertyValue("--dux-list-fade-bar")).toBe("0px")
    withScrollbar(own)
    expect(own.style.getPropertyValue("--dux-list-fade-bar")).toBe("15px")
    cleanup()

    render(
      <div data-slot="modal-body" data-testid="body">
        <ScrollList scroll="enclosing">row</ScrollList>
      </div>,
    )
    const body = screen.getByTestId("body")
    withScrollbar(body)
    expect(body.style.getPropertyValue("--dux-list-fade-bar")).toBe("15px")
  })

  it("adds the strip and a focus ring's edges back opaque, and keeps the viewport's own transition", () => {
    const css = readFileSync(resolve(process.cwd(), "src/index.css"), "utf8")
    const rule = (selector: string) => css.slice(css.indexOf(`${selector} {`)).split("}")[0]
    expect(rule("[data-scroll-list-fade]")).toMatch(/mask-size:\s*calc\(100% - var\(--dux-list-fade-bar\)\) 100%/)
    expect(rule("[data-scroll-list-fade]:focus-visible")).toContain("--dux-list-fade-ring: 3px")
    expect(rule('[data-scroll-list-fade][data-slot="scroll-area-viewport"]')).toMatch(/box-shadow/)
  })
})

describe("ScrollList reveal", () => {
  it("drops the scroll padding of a box that must rest on whole rows", () => {
    const { container } = render(
      <ScrollList scroll="own" height="fill" scrollbar="gutter" reveal="flush">
        row
      </ScrollList>,
    )
    expect((container.firstElementChild as HTMLElement).hasAttribute("data-scroll-list-flush")).toBe(true)
  })
})

describe("ScrollListRows", () => {
  it("renders its children as they are", () => {
    render(
      <ScrollListRows gap="normal" semantics="list">
        <li>
          <button type="button" data-x="kept">
            Alpha
          </button>
        </li>
      </ScrollListRows>,
    )
    const button = screen.getByRole("button", { name: "Alpha" })
    expect(button.getAttribute("data-x")).toBe("kept")
    expect(screen.getByRole("list").contains(button)).toBe(true)
  })

  it("moves through a listbox with the arrows, Home and End", () => {
    const onMove = vi.fn()
    render(
      <ScrollListRows gap="tight" semantics="listbox" label="Things" movement={{ count: 3, at: 1, onMove }}>
        <li role="option" aria-selected tabIndex={0}>
          one
        </li>
      </ScrollListRows>,
    )
    const listbox = screen.getByRole("listbox", { name: "Things" })
    for (const key of ["ArrowDown", "ArrowUp", "Home", "End"]) {
      expect(fireEvent.keyDown(screen.getByRole("option"), { key })).toBe(false)
    }
    expect(onMove.mock.calls.map(([i]) => i)).toEqual([2, 0, 0, 2])
    expect(fireEvent.keyDown(listbox, { key: "a" })).toBe(true)
    expect(onMove).toHaveBeenCalledTimes(4)
  })
})

describe("ScrollListRows as a grid of rows with an action", () => {
  // A menu button opens its menu on the up and down arrows and stops the key there.
  const ownKeys = vi.fn((event: React.KeyboardEvent) => event.stopPropagation())

  function Grid({
    onMove,
    onPress,
    pressByKey = true,
  }: {
    onMove: (index: number) => void
    onPress?: () => void
    pressByKey?: boolean
  }) {
    const names = ["One", "Two", "Three"]
    return (
      <ScrollListRows gap="tight" semantics="grid" label="Things" movement={{ count: 3, onMove }}>
        {names.map((name, index) => (
          <ScrollListGridRow
            key={name}
            index={index}
            selected={index === 0}
            tabbable={index === 0}
            disabled={false}
            height="regular"
            entry={<span>{name}</span>}
            action={
              index === 2 ? undefined : (
                <button type="button" tabIndex={-1} onKeyDown={ownKeys}>
                  {`Actions for ${name}`}
                </button>
              )
            }
            onPress={onPress}
            pressByKey={pressByKey}
          />
        ))}
      </ScrollListRows>
    )
  }

  afterEach(() => ownKeys.mockClear())

  it("names each row by its entry alone, and draws an action's cell only for a row that has one", () => {
    render(<Grid onMove={() => {}} />)
    const grid = screen.getByRole("treegrid", { name: "Things" })
    const rows = within(grid).getAllByRole("row")
    expect(rows.map((row) => row.getAttribute("aria-selected"))).toEqual(["true", "false", "false"])
    expect(screen.getByRole("row", { name: "Two" })).toBe(rows[1])
    expect(rows.map((row) => [...row.children].map((cell) => cell.getAttribute("role")))).toEqual([
      ["gridcell", "gridcell"],
      ["gridcell", "gridcell"],
      ["gridcell"],
    ])
    expect(within(rows[1]).getByRole("button", { name: "Actions for Two" })).toBeTruthy()
  })

  it("moves from a row with the arrows, Home and End, and reaches its action with the forward arrow", () => {
    const onMove = vi.fn()
    render(<Grid onMove={onMove} />)
    const two = screen.getByRole("row", { name: "Two" })
    for (const key of ["ArrowDown", "ArrowUp", "Home", "End"]) {
      expect(fireEvent.keyDown(two, { key })).toBe(false)
    }
    expect(onMove.mock.calls.map(([i]) => i)).toEqual([2, 0, 0, 2])

    two.focus()
    expect(fireEvent.keyDown(two, { key: "ArrowRight" })).toBe(false)
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Actions for Two" }))
    const three = screen.getByRole("row", { name: "Three" })
    three.focus()
    fireEvent.keyDown(three, { key: "ArrowRight" })
    expect(document.activeElement).toBe(three)
  })

  it("moves from an action as from its row, before the action's own keys, and goes back to its row", () => {
    const onMove = vi.fn()
    render(<Grid onMove={onMove} />)
    const action = screen.getByRole("button", { name: "Actions for Two" })
    for (const key of ["ArrowDown", "ArrowUp", "Home", "End"]) {
      expect(fireEvent.keyDown(action, { key })).toBe(false)
    }
    expect(onMove.mock.calls.map(([i]) => i)).toEqual([2, 0, 0, 2])
    expect(ownKeys).not.toHaveBeenCalled()

    action.focus()
    expect(fireEvent.keyDown(action, { key: "ArrowLeft" })).toBe(false)
    expect(document.activeElement).toBe(screen.getByRole("row", { name: "Two" }))
    expect(onMove).toHaveBeenCalledTimes(4)
  })

  it("leaves keys from an action's open menu to the menu", () => {
    const onMove = vi.fn()
    render(
      <ScrollListRows gap="tight" semantics="grid" label="Things" movement={{ count: 1, onMove }}>
        <ScrollListGridRow
          index={0}
          selected
          tabbable
          disabled={false}
          height="regular"
          entry="One"
          action={createPortal(<button type="button">Duplicate</button>, document.body)}
        />
      </ScrollListRows>,
    )
    expect(fireEvent.keyDown(screen.getByRole("button", { name: "Duplicate" }), { key: "ArrowDown" })).toBe(true)
    expect(onMove).not.toHaveBeenCalled()
  })

  // The caller hands over the drag's movement as data; the row moves itself
  // along the list's one axis, and starts a drag from its entry only.
  it("moves a dragged row by the offset it is given, and starts a drag from its entry", () => {
    const start = vi.fn()
    const row = (offsetY: number | null) => (
      <ScrollListRows gap="tight" semantics="grid" label="Things">
        <ScrollListGridRow
          index={0}
          selected
          tabbable
          disabled={false}
          height="regular"
          entry="One"
          drag={{
            nodeRef: () => {},
            offsetY,
            transition: "transform 200ms ease",
            listeners: { onPointerDown: start },
            dragging: offsetY !== null,
          }}
        />
      </ScrollListRows>
    )
    const { rerender } = render(row(12.6))
    const one = screen.getByRole("row", { name: "One" })
    expect(one.style.transform).toBe("translate3d(0, 13px, 0)")
    expect(one.style.transition).toBe("transform 200ms ease")
    fireEvent.pointerDown(one.firstElementChild!)
    expect(start).toHaveBeenCalledTimes(1)
    rerender(row(null))
    expect(one.style.transform).toBe("")
  })

  it("presses a row with a click on its entry, and with Enter or Space when asked", () => {
    const onPress = vi.fn()
    render(<Grid onMove={() => {}} onPress={onPress} />)
    const two = screen.getByRole("row", { name: "Two" })
    fireEvent.click(two.firstElementChild!)
    fireEvent.keyDown(two, { key: "Enter" })
    fireEvent.keyDown(two, { key: " " })
    expect(onPress).toHaveBeenCalledTimes(3)
  })

  it("ignores Enter and Space on a row that is not pressed by keys, and still presses it with a click", () => {
    const onPress = vi.fn()
    render(<Grid onMove={() => {}} onPress={onPress} pressByKey={false} />)
    const two = screen.getByRole("row", { name: "Two" })
    expect(fireEvent.keyDown(two, { key: "Enter" })).toBe(true)
    expect(fireEvent.keyDown(two, { key: " " })).toBe(true)
    expect(onPress).not.toHaveBeenCalled()
    fireEvent.click(two.firstElementChild!)
    expect(onPress).toHaveBeenCalledTimes(1)
  })
})

describe("scrollListMoveTarget", () => {
  it("clamps at both ends, and starts from the first row when none is current", () => {
    expect(scrollListMoveTarget("ArrowDown", 2, 3)).toBe(2)
    expect(scrollListMoveTarget("ArrowUp", 0, 3)).toBe(0)
    expect(scrollListMoveTarget("ArrowDown", -1, 3)).toBe(0)
    expect(scrollListMoveTarget("ArrowUp", -1, 3)).toBe(0)
    expect(scrollListMoveTarget("End", -1, 3)).toBe(2)
    expect(scrollListMoveTarget("Tab", 1, 3)).toBeNull()
  })
})
