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
    closeAgentStartupCommand: vi.fn(),
    updateProjectSettings: vi.fn(),
  }
})

installBootStubs()
const { AgentStartupCommandDialog } = await import("./AgentStartupCommandDialog")
const store = await import("@/lib/store")
const close = vi.mocked(store.closeAgentStartupCommand)

const session = {
  id: "s1",
  title: "quacky-mallard",
  workspace: {
    kind: "managed",
    project_id: "p1",
    branch_name: "dux/s1",
    initial_branch: "dux/s1",
    branch_provenance: "created",
    source_branch: "",
    worktree_path: "",
  },
}
const project = { id: "p1", name: "acme", env: {}, startup_command: null }

function seed(target: string | null) {
  mockState = {
    agentStartupCommandTarget: target,
    spine: { sessions: [session], projects: [project] },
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

describe("AgentStartupCommandDialog", () => {
  it("offers Close while saving after five seconds, and the save's late answer leaves the dialog opened since alone", async () => {
    let answer: (saved: { kind: "saved" }) => void = () => {}
    vi.mocked(store.updateProjectSettings).mockImplementation(
      () => new Promise<{ kind: "saved" }>((resolve) => (answer = resolve)),
    )
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] })
    try {
      seed("s1")
      const { rerender } = render(<AgentStartupCommandDialog />)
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
      rerender(<AgentStartupCommandDialog />)
      seed("s1")
      rerender(<AgentStartupCommandDialog />)
    } finally {
      vi.useRealTimers()
    }
    close.mockClear()
    await act(async () => answer({ kind: "saved" }))
    expect(close).not.toHaveBeenCalled()
  })

  it("shows dux's sentence in the form and keeps it open when dux stops the save", async () => {
    vi.mocked(store.updateProjectSettings).mockResolvedValue({
      kind: "stopped",
      tone: "error",
      said: "The startup command for project acme could not be written.",
      field: "startup_command",
      done: [],
      notTried: [],
      sticky: true,
    })
    seed("s1")
    render(<AgentStartupCommandDialog />)
    fireEvent.change(screen.getByRole("textbox", { name: "Startup command" }), {
      target: { value: "npm run dev" },
    })
    fireEvent.click(screen.getByRole("button", { name: "Save" }))

    expect((await screen.findByRole("alert")).textContent).toContain(
      "The startup command for project acme could not be written.",
    )
    expect(close).not.toHaveBeenCalled()
  })

  it("tells a stopped save once in a notice when the person closed while it was saving", async () => {
    let answer: (saved: ProjectSaveResult) => void = () => {}
    vi.mocked(store.updateProjectSettings).mockImplementation(
      () => new Promise<ProjectSaveResult>((resolve) => (answer = resolve)),
    )
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] })
    try {
      seed("s1")
      render(<AgentStartupCommandDialog />)
      fireEvent.change(screen.getByRole("textbox", { name: "Startup command" }), {
        target: { value: "npm run dev" },
      })
      fireEvent.click(screen.getByRole("button", { name: "Save" }))
      act(() => vi.advanceTimersByTime(5000))
      fireEvent.click(screen.getByRole("button", { name: "Close while saving" }))
    } finally {
      vi.useRealTimers()
    }

    await act(async () =>
      answer({
        kind: "stopped",
        tone: "warning",
        said: "The startup command for project acme was written to config.toml, but dux could not reload it.",
        field: "startup_command",
        done: [],
        notTried: [],
        sticky: true,
      }),
    )
    expect(notice.notifyWarning).toHaveBeenCalledTimes(1)
    expect(notice.notifyWarning).toHaveBeenCalledWith(
      "The startup command for project acme was written to config.toml, but dux could not reload it.",
      { sticky: true },
    )
    expect(notice.notifyError).not.toHaveBeenCalled()
  })
})
