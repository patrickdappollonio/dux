// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react"

import type { DuxState, ProjectSaveResult } from "@/lib/store"
import { installBootStubs } from "@/test/bootStubs"

const notice = vi.hoisted(() => ({ notifyError: vi.fn(), notifyWarning: vi.fn() }))
vi.mock("@/lib/notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/notify")>()
  return { ...actual, notifyError: notice.notifyError, notifyWarning: notice.notifyWarning }
})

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

function seed(target: string | null, availableProviders: string[] = []) {
  mockState = {
    projectSettingsTarget: target,
    spine: { sessions: [], projects: [project] },
    bootstrap: { available_providers: availableProviders },
  } as unknown as DuxState
}

beforeEach(() => {
  installBootStubs()
  close.mockClear()
  vi.mocked(store.updateProjectSettings).mockReset()
  notice.notifyError.mockClear()
  notice.notifyWarning.mockClear()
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
      said: [
        "Provider ",
        { name: "codex", quoted: true },
        " is not configured. Pick one of the configured providers. Not attempted: the startup command.",
      ],
      field: "provider",
      done: [],
      notTried: ["startup_command"],
      sticky: false,
    })
    seed("p1", ["codex"])
    render(<ProjectSettingsDialog />)
    const providerPicker = screen.getByRole("combobox", { name: "Default provider" })
    fireEvent.click(providerPicker)
    const option = await screen.findByRole("option", { name: "codex" })
    fireEvent.pointerDown(option, { pointerType: "mouse" })
    fireEvent.click(option)
    const startup = screen.getByRole("textbox", { name: "Startup command" })
    fireEvent.change(startup, { target: { value: "make" } })
    fireEvent.click(screen.getByRole("button", { name: "Save" }))

    const alert = await screen.findByRole("alert")
    expect(alert.textContent).toContain(
      "Provider codex is not configured. Pick one of the configured providers. Not attempted: the startup command.",
    )
    expect(alert.querySelector("code")?.textContent).toBe("codex")
    // Beside the provider control, not at the bottom of the form.
    expect(alert.previousElementSibling?.textContent).toContain("Default provider")
    expect(alert.nextElementSibling?.textContent).toContain("Auto-reopen agents")
    expect(screen.getAllByRole("alert")).toHaveLength(1)
    expect(notice.notifyError).not.toHaveBeenCalled()
    expect((startup as HTMLTextAreaElement).value).toBe("make")
    expect(close).not.toHaveBeenCalled()
  })

  it("reseeds a field dux applied, leaves the rest as typed, and never sends the applied field again", async () => {
    vi.mocked(store.updateProjectSettings).mockResolvedValue({
      kind: "stopped",
      tone: "warning",
      said: "Only part of the environment was saved. The startup command was saved.",
      field: "env",
      done: ["startup_command"],
      notTried: [],
      sticky: true,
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
      "Only part of the environment was saved. The startup command was saved.",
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

  it("tells a stopped save once in a notice when the person closed while it was saving", async () => {
    let answer: (saved: ProjectSaveResult) => void = () => {}
    vi.mocked(store.updateProjectSettings).mockImplementation(
      () => new Promise<ProjectSaveResult>((resolve) => (answer = resolve)),
    )
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] })
    try {
      seed("p1")
      render(<ProjectSettingsDialog />)
      fireEvent.change(screen.getByRole("textbox", { name: "Startup command" }), {
        target: { value: "make" },
      })
      fireEvent.click(screen.getByRole("button", { name: "Save" }))
      act(() => vi.advanceTimersByTime(5000))
      fireEvent.click(screen.getByRole("button", { name: "Close while saving" }))
      expect(close).toHaveBeenCalledTimes(1)
    } finally {
      vi.useRealTimers()
    }

    await act(async () =>
      answer({
        kind: "stopped",
        tone: "error",
        said: "The startup command could not be written.",
        field: "startup_command",
        done: [],
        notTried: [],
        sticky: true,
      }),
    )
    expect(notice.notifyError).toHaveBeenCalledTimes(1)
    expect(notice.notifyError).toHaveBeenCalledWith("The startup command could not be written.", {
      sticky: true,
    })
    expect(notice.notifyWarning).not.toHaveBeenCalled()
  })

  it("tells a stopped save once in a notice when its project disappeared while it was saving", async () => {
    let answer: (saved: ProjectSaveResult) => void = () => {}
    vi.mocked(store.updateProjectSettings).mockImplementation(
      () => new Promise<ProjectSaveResult>((resolve) => (answer = resolve)),
    )
    seed("p1")
    const { rerender } = render(<ProjectSettingsDialog />)
    fireEvent.change(screen.getByRole("textbox", { name: "Startup command" }), {
      target: { value: "make" },
    })
    fireEvent.change(screen.getByRole("textbox", { name: "Environment" }), {
      target: { value: "FOO=1" },
    })
    fireEvent.click(screen.getByRole("button", { name: "Save" }))
    mockState = {
      projectSettingsTarget: "p1",
      spine: { sessions: [], projects: [] },
      bootstrap: { available_providers: [] },
    } as unknown as DuxState
    rerender(<ProjectSettingsDialog />)

    await act(async () =>
      answer({
        kind: "stopped",
        tone: "warning",
        said: "dux is still writing the startup command; the environment was not attempted.",
        field: "startup_command",
        done: [],
        notTried: ["env"],
        sticky: false,
      }),
    )
    expect(notice.notifyWarning).toHaveBeenCalledTimes(1)
    expect(notice.notifyWarning).toHaveBeenCalledWith(
      "dux is still writing the startup command; the environment was not attempted.",
      { sticky: false },
    )
    expect(notice.notifyError).not.toHaveBeenCalled()
  })

  describe("the inherit choice, when the global default's command was not found", () => {
    const seedGlobal = (warned: boolean) => {
      mockState = {
        projectSettingsTarget: "p1",
        spine: { sessions: [], projects: [project] },
        bootstrap: {
          available_providers: ["codex", "gone"],
          global_default_provider: "gone",
          provider_warnings: warned
            ? { gone: ["The command ", { name: "gone-cli" }, " is not installed or was not detected."] }
            : {},
        },
      } as unknown as DuxState
    }

    it("carries the warning on the trigger and on its option, and only then", async () => {
      seedGlobal(true)
      render(<ProjectSettingsDialog />)
      const trigger = screen.getByRole("combobox", { name: "Default provider" })
      expect(trigger.textContent).toContain("Inherit global default")
      expect(trigger.querySelector('[role="img"]')).not.toBeNull()
      fireEvent.click(trigger)
      const inherit = await screen.findByRole("option", { name: /Inherit global default/ })
      expect(inherit.querySelector('[role="img"]')).not.toBeNull()
      expect(inherit.querySelector('[tabindex]:not([tabindex="-1"]), button')).toBeNull()
      const codex = await screen.findByRole("option", { name: "codex" })
      expect(codex.querySelector('[role="img"]')).toBeNull()
    })

    it("shows nothing when the global default was found", async () => {
      seedGlobal(false)
      render(<ProjectSettingsDialog />)
      const trigger = screen.getByRole("combobox", { name: "Default provider" })
      expect(trigger.querySelector('[role="img"]')).toBeNull()
    })
  })
})
