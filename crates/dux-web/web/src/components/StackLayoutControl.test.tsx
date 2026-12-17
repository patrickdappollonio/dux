// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"
import { Minimize2 } from "lucide-react"

import { StackLayoutControl } from "@/components/StackLayoutControl"
import { ActionButton } from "@/components/ui/action-button"
import type { ComputerLayout } from "@/lib/layoutModel"
import type { SessionView } from "@/lib/types"

afterEach(() => cleanup())

const tokens = (el: Element) => el.className.split(/\s+/).filter(Boolean).sort()

const session = (over: Partial<SessionView> = {}) =>
  ({
    id: "s1",
    status: "active",
    working: false,
    typing: false,
    needs_attention: false,
    ...over,
  }) as SessionView

function draw(layout: ComputerLayout, onLayoutAction = vi.fn(), over: Partial<SessionView> = {}) {
  render(
    <StackLayoutControl
      session={session(over)}
      layout={layout}
      placement={{ kind: "bottom" }}
      onLayoutAction={onLayoutAction}
    />,
  )
  return screen.getByTestId("stack-layout-control")
}

function familyIconButton() {
  render(
    <ActionButton purpose="standard" icon={Minimize2} iconOnly>
      Alone
    </ActionButton>,
  )
  const look = tokens(screen.getByRole("button", { name: "Alone" }))
  cleanup()
  return look
}

describe("StackLayoutControl", () => {
  it.each([
    ["split", ["Hide terminals", "Maximize terminal"]],
    ["agent", ["Show terminals"]],
    ["terminal", ["Restore the split"]],
  ] as const)("draws the %s layout's actions as the family's squared icon buttons in one group", (layout, labels) => {
    const look = familyIconButton()
    const control = draw(layout)
    const buttons = [...control.querySelectorAll("button")]
    expect(buttons.map((b) => b.getAttribute("aria-label"))).toEqual(labels)
    const group = buttons[0].closest('[role="group"]') as HTMLElement
    for (const button of buttons) {
      expect(tokens(button), layout).toEqual(look)
      expect(button.closest('[role="group"]'), layout).toBe(group)
    }
    expect(group.querySelectorAll('[data-slot="button-group-separator"]'), layout).toHaveLength(labels.length - 1)
    // An outlined button's fill is translucent, and a terminal's text runs under the control.
    expect(tokens(group)).toContain("dux-over-content-surface")
    expect(tokens(group)).not.toContain("rounded-full")
  })

  it("runs each half's own layout action", () => {
    const act = vi.fn()
    draw("split", act)
    fireEvent.click(screen.getByRole("button", { name: "Maximize terminal" }))
    expect(act).toHaveBeenLastCalledWith("maximizeTerminal")
    fireEvent.click(screen.getByRole("button", { name: "Hide terminals" }))
    expect(act).toHaveBeenLastCalledWith("hideTerminals")
    expect(act).toHaveBeenCalledTimes(2)
  })

  it("shows a failed turn nobody has looked at as a red dot beside the maximized terminal", () => {
    const control = draw("terminal", vi.fn(), {
      working: true,
      turn_failed: true,
      turn_failed_unseen: true,
    })
    const dot = control.querySelector("[aria-label='Failed']") as HTMLElement
    expect(dot).not.toBeNull()
    expect(dot.innerHTML).toContain("text-dux-error")
    expect(control.querySelector("[aria-label='The agent is working']")).toBeNull()
  })

  it("shows the agent's state dot beside the maximized terminal's button, outside it", () => {
    const control = draw("terminal", vi.fn(), { needs_attention: true })
    const dot = control.querySelector("[aria-label='Needs attention']") as HTMLElement
    expect(dot).not.toBeNull()
    const button = screen.getByRole("button", { name: "Restore the split" })
    expect(button.contains(dot)).toBe(false)
    expect(button.closest('[role="group"]')?.contains(dot)).toBe(false)
  })
})
