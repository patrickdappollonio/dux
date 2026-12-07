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
  vi.mocked(store.updateProjectSettings).mockReset()
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe("ProjectSettingsDialog", () => {
  it("offers Close while saving after five seconds, and the save's late answer leaves the dialog opened since alone", async () => {
    let answer: (saved: { kind: "saved" }) => void = () => {}
    vi.mocked(store.updateProjectSettings).mockImplementation(
      () => new Promise<{ kind: "saved" }>((resolve) => (answer = resolve)),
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
    await act(async () => answer({ kind: "saved" }))
    expect(close).not.toHaveBeenCalled()
  })

  it("shows dux's refusal beside the provider control, once, and keeps the unapplied fields as typed", async () => {
    vi.mocked(store.updateProjectSettings).mockResolvedValue({
      kind: "stopped",
      tone: "error",
      said: 'Provider "nope" is not configured.',
      field: "provider",
      done: [],
      notTried: ["startup_command"],
    })
    seed("p1")
    render(<ProjectSettingsDialog />)
    const startup = screen.getByRole("textbox", { name: "Startup command" })
    fireEvent.change(startup, { target: { value: "make" } })
    fireEvent.click(screen.getByRole("button", { name: "Save" }))

    expect((await screen.findByRole("alert")).textContent).toContain(
      'Provider "nope" is not configured.',
    )
    expect(screen.getAllByText(/Provider "nope" is not configured\./)).toHaveLength(1)
    expect((startup as HTMLTextAreaElement).value).toBe("make")
    expect(close).not.toHaveBeenCalled()
  })

  it("reseeds a field dux applied, leaves the rest as typed, and never sends the applied field again", async () => {
    vi.mocked(store.updateProjectSettings).mockResolvedValue({
      kind: "stopped",
      tone: "warning",
      said: "dux is still writing the startup command; the environment was not attempted.",
      field: "env",
      done: ["startup_command"],
      notTried: ["env"],
    })
    seed("p1")
    render(<ProjectSettingsDialog />)
    fireEvent.change(screen.getByRole("textbox", { name: "Startup command" }), {
      target: { value: "make" },
    })
    fireEvent.change(screen.getByRole("textbox", { name: "Environment" }), {
      target: { value: "FOO=1" },
    })
    fireEvent.click(screen.getByRole("button", { name: "Save" }))

    expect((await screen.findByRole("status")).textContent).toContain(
      "dux is still writing the startup command; the environment was not attempted.",
    )
    expect(screen.getByRole("textbox", { name: "Startup command" })).toHaveProperty(
      "value",
      "make",
    )
    expect(screen.getByRole("textbox", { name: "Environment" })).toHaveProperty(
      "value",
      "FOO=1",
    )
    expect(close).not.toHaveBeenCalled()

    fireEvent.click(screen.getByRole("button", { name: "Save" }))
    await vi.waitFor(() => expect(store.updateProjectSettings).toHaveBeenCalledTimes(2))
    expect(vi.mocked(store.updateProjectSettings).mock.calls[1].slice(0, 2)).toEqual([
      "p1",
      { env: { FOO: "1" } },
    ])
  })

  it("closes when dux took every field and only its write is still running", async () => {
    vi.mocked(store.updateProjectSettings).mockResolvedValue({ kind: "still-writing" })
    seed("p1")
    render(<ProjectSettingsDialog />)
    fireEvent.change(screen.getByRole("textbox", { name: "Startup command" }), {
      target: { value: "make" },
    })
    fireEvent.click(screen.getByRole("button", { name: "Save" }))
    await vi.waitFor(() => expect(close).toHaveBeenCalledTimes(1))
  })
})
