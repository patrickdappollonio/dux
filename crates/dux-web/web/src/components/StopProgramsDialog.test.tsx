// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"

import { chip } from "@/lib/prose"
import type { DuxState } from "@/lib/store"
import { installBootStubs } from "@/test/bootStubs"

let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    closeStopPrograms: vi.fn(),
    keepStopProgramsWorktree: vi.fn(),
    stopProgramsAndDeleteWorktree: vi.fn(),
  }
})

installBootStubs()
const { StopProgramsDialog } = await import("./StopProgramsDialog")
const store = await import("@/lib/store")
const closeStopPrograms = vi.mocked(store.closeStopPrograms)
const stopPrograms = vi.mocked(store.stopProgramsAndDeleteWorktree)

beforeEach(() => {
  installBootStubs()
  closeStopPrograms.mockClear()
  stopPrograms.mockReset()
  mockState = {
    stopProgramsAsk: {
      target: {
        asked: { run: "r1", turn: 5 },
        project_id: "p1",
        folder: "/w/agent",
        delete_branch: false,
        maker_unknown: false,
        programs: [
          {
            pid: 12,
            start_time: "1",
            command: "npm exec",
            session: 10,
            session_start: "2",
          },
        ],
      },
      question: ["The worktree at ", chip("/w/agent"), " is still in use."],
    },
    stopProgramsBusy: false,
  } as unknown as DuxState
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe("StopProgramsDialog", () => {
  // A row another device drives is no attached-device refusal: the dialog
  // stays open and says why, as the other guarded dialogs do.
  it("stays open with dux's sentence when the stop is refused for another reason", async () => {
    stopPrograms.mockResolvedValueOnce({
      kind: "refused",
      message: ["Firefox on Linux is driving ", chip("Terminal 1"), "."],
      notice: "error",
    })
    render(<StopProgramsDialog />)
    fireEvent.click(await screen.findByRole("button", { name: "Stop and delete" }))
    const said = await screen.findByRole("alert")
    expect(said.textContent).toBe("Firefox on Linux is driving Terminal 1.")
    expect(closeStopPrograms).not.toHaveBeenCalled()
    expect(screen.getByRole("button", { name: "Stop and delete" }).getAttribute("aria-busy")).toBeNull()
  })
})
