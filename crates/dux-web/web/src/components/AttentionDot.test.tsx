// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest"
import { cleanup, render, screen } from "@testing-library/react"

import { AttentionDot } from "./AttentionDot"

afterEach(() => {
  cleanup()
})

describe("AttentionDot", () => {
  it("renders the cyan-frost fill and keeps the pulse animation", () => {
    render(<AttentionDot />)
    const dot = screen.getByLabelText("Needs attention")
    expect(dot.className).toContain("bg-cyan-100")
    expect(dot.className).toContain("motion-safe:animate-attention-pulse")
  })

  it("says Failed in the error color for a failed turn, with the same pulse", () => {
    render(<AttentionDot call="failed" />)
    const dot = screen.getByLabelText("Failed")
    expect(dot.className).toContain("bg-dux-error")
    expect(dot.className).toContain("motion-safe:animate-attention-pulse")
    expect(dot.className).toContain("motion-reduce:animate-none")
  })
})
