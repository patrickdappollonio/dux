// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"
import { RotateCw, TriangleAlert } from "lucide-react"
import type { ReactNode } from "react"

import { SimpleTooltip } from "@/components/SimpleTooltip"
import { ActionButton } from "@/components/ui/action-button"

import { FailedLoad, RetryButton } from "./retry-button"

afterEach(cleanup)

describe("RetryButton", () => {
  it("says Retry with the one retry icon and asks again on a press", () => {
    const onRetry = vi.fn()
    render(<RetryButton onRetry={onRetry} />)
    const button = screen.getByRole("button", { name: "Retry" })
    expect(button.querySelector("svg.lucide-rotate-cw")).not.toBeNull()
    fireEvent.click(button)
    expect(onRetry).toHaveBeenCalledTimes(1)
  })

  it("keeps the place's own wording, and the touch floor in every size that has none by height", () => {
    render(<RetryButton onRetry={() => {}} label="Couldn't refresh · Retry" size="row" />)
    const row = screen.getByRole("button", { name: "Couldn't refresh · Retry" })
    expect(row.className).toContain("pointer-coarse:min-h-10")
    cleanup()
    render(<RetryButton onRetry={() => {}} />)
    expect(screen.getByRole("button").className).toContain("pointer-coarse:min-h-10")
  })

  // One change to the family reaches both: each is drawn exactly as the family
  // draws its look.
  it("is the family's standard button in every place it sits", () => {
    const sorted = (el: Element) => el.className.split(/\s+/).filter(Boolean).sort()
    const cases: [ReactNode, ReactNode][] = [
      [<RetryButton onRetry={() => {}} />, <ActionButton purpose="standard" icon={RotateCw}>Retry</ActionButton>],
      [
        <RetryButton onRetry={() => {}} size="row" />,
        <ActionButton purpose="standard" icon={RotateCw}>Retry</ActionButton>,
      ],
      [
        <RetryButton onRetry={() => {}} size="page" />,
        <ActionButton purpose="standard" size="xl" icon={RotateCw}>Retry</ActionButton>,
      ],
      [
        <RetryButton onRetry={() => {}} size="cell" warning label="Couldn't refresh · Retry" />,
        <ActionButton purpose="standard" size="sm" icon={TriangleAlert}>Couldn't refresh · Retry</ActionButton>,
      ],
      [
        <RetryButton onRetry={() => {}} size="treeRow" listRow={{ height: 28, indentRem: 1 }} label="Failed to load. Retry" />,
        <ActionButton purpose="standard" size="sm" icon={RotateCw} listRow={{ height: 28, indentRem: 1 }}>Failed to load. Retry</ActionButton>,
      ],
    ]
    for (const [retry, family] of cases) {
      render(<>{retry}</>)
      const drawn = screen.getByRole("button")
      const [classes, inner] = [sorted(drawn), drawn.innerHTML]
      cleanup()
      render(<>{family}</>)
      expect(classes).toEqual(sorted(screen.getByRole("button")))
      expect(inner).toBe(screen.getByRole("button").innerHTML)
      cleanup()
    }
  })

  it("is the whole of a tree's row, its words indented as the row's, with no touch floor to outgrow it", () => {
    render(<RetryButton onRetry={() => {}} size="treeRow" listRow={{ height: 32, indentRem: 1.75 }} label="Failed to load. Retry" />)
    const row = screen.getByRole("button", { name: "Failed to load. Retry" })
    expect(row.style.height).toBe("32px")
    expect(row.style.paddingLeft).toBe("1.75rem")
    expect(row.className.split(/\s+/)).toContain("w-full")
    expect(row.className.split(/\s+/).filter((t) => /(^|:)min-h-|:h-/.test(t))).toEqual([])
  })

  it("receives a wrapper's trigger props and ref, so a tooltip around it opens", async () => {
    render(
      <SimpleTooltip content="the server said no" delay={0}>
        <RetryButton onRetry={() => {}} />
      </SimpleTooltip>,
    )
    const button = screen.getByRole("button", { name: "Retry" })
    expect(button.getAttribute("data-slot")).toBe("tooltip-trigger")
    fireEvent.focus(button)
    expect(await screen.findByText("the server said no")).toBeTruthy()
  })

  it("still repeats the load when a wrapper hands it a click of its own", () => {
    const onRetry = vi.fn()
    const own = vi.fn()
    render(<RetryButton onRetry={onRetry} onClick={own} />)
    fireEvent.click(screen.getByRole("button"))
    expect(own).toHaveBeenCalledTimes(1)
    expect(onRetry).toHaveBeenCalledTimes(1)
  })

  it("takes no press while disabled", () => {
    const onRetry = vi.fn()
    render(<RetryButton onRetry={onRetry} disabled />)
    fireEvent.click(screen.getByRole("button"))
    expect(onRetry).not.toHaveBeenCalled()
  })
})

describe("FailedLoad", () => {
  it("shows the failure's sentence with the retry beside it", () => {
    const onRetry = vi.fn()
    render(<FailedLoad message="Failed to fetch" onRetry={onRetry} />)
    expect(screen.getByText("Failed to fetch")).toBeTruthy()
    // Only the sentence is red, never the button's own text.
    expect(screen.getByText("Failed to fetch").className).toContain("text-destructive")
    expect(screen.getByRole("button", { name: "Retry" }).closest(".text-destructive")).toBeNull()
    fireEvent.click(screen.getByRole("button", { name: "Retry" }))
    expect(onRetry).toHaveBeenCalledTimes(1)
  })

  it("tells a screen reader the sentence once, and not the button", () => {
    render(<FailedLoad message="Failed to fetch" onRetry={() => {}} />)
    const alerts = screen.getAllByRole("alert")
    expect(alerts).toHaveLength(1)
    expect(alerts[0].textContent).toBe("Failed to fetch")
  })
})
