import { describe, expect, it } from "vitest"

import { ALWAYS_REVEALED_ON_TOUCH } from "./touchReveal"

describe("ALWAYS_REVEALED_ON_TOUCH", () => {
  // This is a question about the POINTER: answering it with the viewport-width
  // breakpoint would leave a landscape tablet (desktop layout, finger for a
  // pointer) unable to reach the menu.
  it("asks about the pointer rather than the viewport width", () => {
    expect(ALWAYS_REVEALED_ON_TOUCH).not.toMatch(/\bmd:|max-md:/)
  })
})
