// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react"

import type { DuxState } from "@/lib/store"
import { installBootStubs } from "@/test/bootStubs"
import { calloutAround } from "@/test/callout"

const discardMock = vi.fn()
const keepMock = vi.fn()
let mockState: DuxState

vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    discardVanishedEditor: () => discardMock(),
    keepVanishedEditor: () => keepMock(),
  }
})

installBootStubs()
const { ConfirmVanishedEditorDialog } = await import(
  "./ConfirmVanishedEditorDialog"
)

function seed(gone: DuxState["editorTargetGone"]) {
  mockState = { editorTargetGone: gone } as DuxState
}

beforeEach(() => {
  cleanup()
  discardMock.mockClear()
  keepMock.mockClear()
})

describe("the vanished-root confirm", () => {
  it("stays shut while the editor's root is still there", () => {
    seed(null)
    render(<ConfirmVanishedEditorDialog />)
    expect(screen.queryByRole("dialog")).toBeNull()
  })

  it("says a terminal closed and offers keeping the text on screen", async () => {
    seed({
      kind: "terminal",
      terminalId: "t1",
      owner: { kind: "standalone" },
    })
    render(<ConfirmVanishedEditorDialog />)
    expect(
      screen.getByText(/that terminal closed while you were editing/i),
    ).not.toBeNull()
    // The safe half is the default focus, and it is the one that keeps the
    // words where they can be copied out.
    const keep = screen.getByRole("button", { name: "Keep it open" })
    await waitFor(() => expect(document.activeElement).toBe(keep))
    fireEvent.click(keep)
    expect(keepMock).toHaveBeenCalledTimes(1)
    expect(discardMock).not.toHaveBeenCalled()
  })

  // Its confirm discards the unsaved edits, the same loss the close-tab confirm
  // names in red, and the sentence is there when the dialog opens: a note.
  it("says what happened to the edits in a danger callout, for an agent and for a terminal", () => {
    for (const gone of [
      { kind: "agent", sessionId: "s1" },
      { kind: "terminal", terminalId: "t1", owner: { kind: "standalone" } },
    ] as const) {
      seed(gone)
      render(<ConfirmVanishedEditorDialog />)
      const read = calloutAround(screen.getByText(/Keep this open if you want to copy the text out first/))
      expect(read?.tone).toBe("danger")
      expect(read?.role).toBe("note")
      expect(read?.element.textContent).toContain("can no longer be saved from here")
      cleanup()
    }
  })

  it("names the agent case differently, and its discard is the destructive half", () => {
    seed({ kind: "agent", sessionId: "s1" })
    render(<ConfirmVanishedEditorDialog />)
    expect(screen.getByText(/that agent is gone/i)).not.toBeNull()
    const discard = screen.getByRole("button", { name: "Discard & leave" })
    expect(discard.className).toContain("destructive")
    fireEvent.click(discard)
    expect(discardMock).toHaveBeenCalledTimes(1)
  })
})
