// @vitest-environment jsdom
import { cleanup, render } from "@testing-library/react"
import { afterEach, describe, expect, it } from "vitest"

import { FileStatusIcon } from "./FileStatusIcon"

afterEach(cleanup)

describe("FileStatusIcon", () => {
  it("paints renamed, copied and conflicted markers with the theme's tokens", () => {
    const { container, rerender } = render(<FileStatusIcon status="R" tooltip={false} />)
    const glyph = () => container.querySelector('[role="img"]')!
    expect(glyph().className).toContain("text-dux-info")
    rerender(<FileStatusIcon status="C" tooltip={false} />)
    expect(glyph().className).toContain("text-dux-info")
    rerender(<FileStatusIcon status="U" tooltip={false} />)
    expect(glyph().className).toContain("text-dux-warning")
    expect(glyph().className).not.toMatch(/text-(?:blue|orange)-\d{3}/)
  })
})
