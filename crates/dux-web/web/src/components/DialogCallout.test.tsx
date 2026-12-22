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
})
