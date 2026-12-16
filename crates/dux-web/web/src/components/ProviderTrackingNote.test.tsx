// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import { cleanup, render } from "@testing-library/react"

import type { Prose } from "@/lib/prose"

let notes: Record<string, Prose> | undefined
let warnings: Record<string, Prose> | undefined

vi.mock("@/lib/store", () => ({
  startDormantTab: vi.fn(),
  useDux: () => ({
    spine: null,
    bootstrap: { provider_notes: notes, provider_warnings: warnings },
  }),
  useDuxSelector: () => false,
}))

const { ProviderTrackingNote } = await import("./ProviderTrackingNote")
const { DormantTabCard } = await import("./DormantTabCard")

afterEach(() => {
  cleanup()
  notes = undefined
  warnings = undefined
})

describe("ProviderTrackingNote", () => {
  it("says the note for its provider, quietly, with no warning mark", () => {
    notes = { claude: ["The command ", { name: "claude" }, " is too old to track."] }
    const { container } = render(<ProviderTrackingNote provider="claude" />)
    expect(container.textContent).toBe("The command claude is too old to track.")
    expect(container.querySelector('[role="img"]')).toBeNull()
  })

  it("says nothing for a provider without one", () => {
    notes = { claude: ["too old"] }
    const { container } = render(<ProviderTrackingNote provider="codex" />)
    expect(container.textContent).toBe("")
  })

  it("is on a stopped tab's card and never as the not-installed warning", () => {
    notes = { claude: ["The command ", { name: "claude" }, " is too old to track."] }
    const { container } = render(<DormantTabCard sessionId="s1" tabId="b2" provider="claude" />)
    expect(container.textContent).toContain("The command claude is too old to track.")
    expect(container.querySelector('[role="img"]')).toBeNull()
  })
})
