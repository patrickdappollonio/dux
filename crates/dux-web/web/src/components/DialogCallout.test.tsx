// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest"
import { cleanup, render, screen } from "@testing-library/react"

import { calloutAround } from "@/test/callout"
import { DialogCallout } from "./DialogCallout"

afterEach(cleanup)

describe("DialogCallout", () => {
  it("is red for what a confirm destroys and yellow for a caution", () => {
    render(
      <>
        <DialogCallout kind="destroys">It goes.</DialogCallout>
        <DialogCallout kind="caution">Mind it.</DialogCallout>
      </>,
    )
    expect(calloutAround(screen.getByText("It goes."))?.tone).toBe("danger")
    expect(calloutAround(screen.getByText("Mind it."))?.tone).toBe("warning")
  })

  // A statement there when the dialog opens is read with the dialog; only words
  // that appear after the user acted interrupt.
  it("is a note unless it is told to announce", () => {
    render(
      <>
        <DialogCallout kind="destroys">Standing.</DialogCallout>
        <DialogCallout kind="caution" announce="alert">
          Raised.
        </DialogCallout>
      </>,
    )
    expect(calloutAround(screen.getByText("Standing."))?.role).toBe("note")
    expect(calloutAround(screen.getByText("Raised."))?.role).toBe("alert")
    expect(screen.getAllByRole("alert")).toHaveLength(1)
  })

  // Colour alone tells the kinds apart on screen, so each carries a visually
  // hidden word a screen reader speaks before the sentence; the icon is
  // decoration. The words hold for every use of the kind.
  it("tells a screen reader which kind it is without colour", () => {
    render(
      <>
        <DialogCallout kind="destroys">It goes.</DialogCallout>
        <DialogCallout kind="caution">Mind it.</DialogCallout>
      </>,
    )
    const red = calloutAround(screen.getByText("It goes."))!.element
    const yellow = calloutAround(screen.getByText("Mind it."))!.element
    expect(red.textContent).toBe("Danger: It goes.")
    expect(yellow.textContent).toBe("Caution: Mind it.")
    const hidden = red.querySelector(".sr-only")
    expect(hidden?.textContent).toBe("Danger: ")
    expect(red.querySelector("svg")?.getAttribute("aria-hidden")).toBe("true")
  })

  // The lead is the callout's first sentence, in the kind's colour and bold,
  // spoken after the kind; the rest keeps its own paragraphs.
  it("opens with a bold lead sentence in the kind's colour, spoken after the kind", () => {
    render(
      <DialogCallout kind="caution" lead="3 worktrees go.">
        <p>The others stay.</p>
      </DialogCallout>,
    )
    const lead = screen.getByText("3 worktrees go.")
    expect(lead.tagName).toBe("STRONG")
    expect(lead.className).toContain("text-dux-warning")
    const callout = calloutAround(lead)!.element
    expect(callout.textContent).toBe("Caution: 3 worktrees go.The others stay.")
    expect([...callout.querySelectorAll("p")].map((p) => p.textContent)).toEqual([
      "3 worktrees go.",
      "The others stay.",
    ])
  })
})
