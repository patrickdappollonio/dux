// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/react"
import { afterEach, describe, expect, it } from "vitest"

import { LoadingSentence, Spinner } from "@/components/Spinner"

afterEach(cleanup)

describe("Spinner", () => {
  it("turns its ring only where motion is allowed, and says nothing to a screen reader", () => {
    const { container } = render(<Spinner size="md" />)
    const svg = container.querySelector("svg") as SVGElement
    expect(svg.getAttribute("class")).toContain("motion-safe:animate-spin")
    expect(svg.getAttribute("class")).not.toMatch(/(^|\s)animate-spin/)
    expect(svg.getAttribute("aria-hidden")).toBe("true")
  })

  it("keeps its size whatever the row around it does", () => {
    const svg = render(<Spinner size="md" />).container.querySelector("svg")
    expect(svg?.getAttribute("class")).toContain("size-4")
    expect(svg?.getAttribute("class")).toContain("shrink-0")
  })

  it("takes the surrounding text's colour when no tone is named", () => {
    // A spinner on a filled button must not come out grey because its caller
    // left the tone out.
    const ring = render(<Spinner size="md" />).container.querySelector("svg")
    expect(ring?.getAttribute("class")).not.toMatch(/(^|\s)text-(muted-foreground|primary)\b/)
  })
})

describe("LoadingSentence", () => {
  it("makes its sentence a live region only when asked", () => {
    render(
      <>
        <LoadingSentence size="sm" announce>
          Loading A…
        </LoadingSentence>
        <LoadingSentence size="sm">Loading B…</LoadingSentence>
      </>,
    )
    expect(screen.getByRole("status").textContent).toBe("Loading A…")
    expect(screen.getAllByRole("status")).toHaveLength(1)
  })

  it("sizes the ring to its sentence and mutes it with the text", () => {
    const sm = render(<LoadingSentence size="sm">A</LoadingSentence>).container
    expect(sm.querySelector("svg")?.getAttribute("class")).toContain("size-4")
    expect(sm.firstElementChild?.className).toContain("text-muted-foreground")
    const xs = render(<LoadingSentence size="xs">B</LoadingSentence>).container
    expect(xs.querySelector("svg")?.getAttribute("class")).toContain("size-3.5")
  })
})
