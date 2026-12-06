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
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe("AgentStartupCommandDialog", () => {
  it("offers Close while saving after five seconds, and the save's late answer leaves the dialog opened since alone", async () => {
    let answer: (saved: boolean) => void = () => {}
    vi.mocked(store.updateProjectSettings).mockImplementation(
      () => new Promise<boolean>((resolve) => (answer = resolve)),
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
    await act(async () => answer(true))
    expect(close).not.toHaveBeenCalled()
  })
})
