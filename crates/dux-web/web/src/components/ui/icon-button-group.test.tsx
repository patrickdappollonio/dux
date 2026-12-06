// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"
import { ChevronDown, Maximize2, Minimize2 } from "lucide-react"

import { ActionButton, BUTTON_SIZES } from "@/components/ui/action-button"
import { IconButtonGroup } from "@/components/ui/icon-button-group"

afterEach(() => cleanup())

const tokens = (el: Element) => el.className.split(/\s+/).filter(Boolean).sort()

describe("IconButtonGroup", () => {
  it("names each half by its words without showing them, and presses only that half", () => {
    const hide = vi.fn()
    const maximize = vi.fn()
    render(
      <IconButtonGroup
        actions={[
          { label: "Hide terminals", icon: ChevronDown, onClick: hide },
          { label: "Maximize terminal", icon: Maximize2, onClick: maximize },
        ]}
      />,
    )
    const first = screen.getByRole("button", { name: "Hide terminals" })
    const second = screen.getByRole("button", { name: "Maximize terminal" })
    for (const half of [first, second]) {
      expect(half.textContent).toBe("")
      expect(half.querySelector("svg")).not.toBeNull()
    }
    fireEvent.click(second)
    expect(maximize).toHaveBeenCalledTimes(1)
    expect(hide).not.toHaveBeenCalled()
    fireEvent.click(first)
    expect(hide).toHaveBeenCalledTimes(1)
  })

  it("joins its halves in one group with a divider between each pair, each the family's icon button at every size", () => {
    for (const size of BUTTON_SIZES) {
      render(
        <ActionButton purpose="standard" size={size} icon={Minimize2} iconOnly>
          Alone
        </ActionButton>,
      )
      const alone = tokens(screen.getByRole("button", { name: "Alone" }))
      cleanup()
      render(
        <IconButtonGroup
          size={size}
          actions={[
            { label: "One", icon: ChevronDown, onClick: () => {} },
            { label: "Two", icon: Maximize2, onClick: () => {} },
            { label: "Three", icon: Minimize2, onClick: () => {} },
          ]}
        />,
      )
      const halves = ["One", "Two", "Three"].map((name) => screen.getByRole("button", { name }))
      const group = halves[0].closest('[role="group"]') as HTMLElement
      for (const half of halves) {
        expect(half.closest('[role="group"]'), size).toBe(group)
        expect(tokens(half), size).toEqual(alone)
        expect(tokens(half), size).not.toContain("rounded-full")
      }
      const kids = [...group.children]
      expect(kids.map((kid) => (kid.tagName === "BUTTON" ? "button" : kid.getAttribute("data-slot"))), size).toEqual([
        "button",
        "button-group-separator",
        "button",
        "button-group-separator",
        "button",
      ])
      cleanup()
    }
  })

  // The halves are already two buttons, and a stack's own divider is the
  // separator a screen reader should meet beside the group.
  it("draws its dividers for the eye only", () => {
    render(
      <IconButtonGroup
        actions={[
          { label: "Hide terminals", icon: ChevronDown, onClick: () => {} },
          { label: "Maximize terminal", icon: Maximize2, onClick: () => {} },
        ]}
      />,
    )
    expect(screen.queryAllByRole("separator")).toEqual([])
    expect(document.querySelectorAll('[data-slot="button-group-separator"]')).toHaveLength(1)
  })

  it("is one squared icon button with one action, with no divider", () => {
    render(<IconButtonGroup actions={[{ label: "Restore the split", icon: Minimize2, onClick: () => {} }]} />)
    const button = screen.getByRole("button", { name: "Restore the split" })
    const group = button.closest('[role="group"]') as HTMLElement
    expect([...group.children]).toEqual([button])
    expect(tokens(button)).not.toContain("rounded-full")
  })

  it("takes no press on an unavailable half while the other still runs", () => {
    const hide = vi.fn()
    const maximize = vi.fn()
    render(
      <IconButtonGroup
        actions={[
          { label: "Hide terminals", icon: ChevronDown, onClick: hide, disabled: true },
          { label: "Maximize terminal", icon: Maximize2, onClick: maximize },
        ]}
      />,
    )
    const first = screen.getByRole("button", { name: "Hide terminals" }) as HTMLButtonElement
    expect(first.disabled).toBe(true)
    fireEvent.click(first)
    fireEvent.click(screen.getByRole("button", { name: "Maximize terminal" }))
    expect(hide).not.toHaveBeenCalled()
    expect(maximize).toHaveBeenCalledTimes(1)
  })
})
