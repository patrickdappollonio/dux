// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react"

import type { DuxState } from "@/lib/store"
import { installBootStubs } from "@/test/bootStubs"

let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    closeProjectSettings: vi.fn(),
    updateProjectSettings: vi.fn(),
  }
})

installBootStubs()
const { ProjectSettingsDialog } = await import("./ProjectSettingsDialog")
const store = await import("@/lib/store")
const close = vi.mocked(store.closeProjectSettings)

const project = { id: "p1", name: "acme", env: {}, startup_command: null }

function seed(target: string | null) {
  mockState = {
    projectSettingsTarget: target,
    spine: { sessions: [], projects: [project] },
    bootstrap: { available_providers: [] },
  } as unknown as DuxState
}

beforeEach(() => {
  installBootStubs()
  close.mockClear()
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe("ProjectSettingsDialog", () => {
  it("offers Close while saving after five seconds, and the save's late answer leaves the dialog opened since alone", async () => {
    let answer: (saved: boolean) => void = () => {}
    vi.mocked(store.updateProjectSettings).mockImplementation(
      () => new Promise<boolean>((resolve) => (answer = resolve)),
    )
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] })
    try {
      seed("p1")
      const { rerender } = render(<ProjectSettingsDialog />)
      fireEvent.change(screen.getByRole("textbox", { name: "Startup command" }), {
        target: { value: "npm run dev" },
      })
      fireEvent.click(screen.getByRole("button", { name: "Save" }))
      act(() => vi.advanceTimersByTime(4900))
      expect(screen.queryByRole("button", { name: "Close while saving" })).toBeNull()
      act(() => vi.advanceTimersByTime(100))
      fireEvent.click(screen.getByRole("button", { name: "Close while saving" }))
      expect(close).toHaveBeenCalledTimes(1)
      seed(null)
      rerender(<ProjectSettingsDialog />)
      seed("p1")
      rerender(<ProjectSettingsDialog />)
    } finally {
      vi.useRealTimers()
    }
    close.mockClear()
    await act(async () => answer(true))
    expect(close).not.toHaveBeenCalled()
  })
})
