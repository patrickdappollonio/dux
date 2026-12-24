// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import type { DuxState, ForceStopClosingTarget } from "@/lib/store"
import type { ClosingTerminalView, SessionView } from "@/lib/types"
import { installBootStubs } from "@/test/bootStubs"
import { calloutAround } from "@/test/callout"
import { CLOSING_TAB_NAMES, closingTabNamesSession } from "@/test/closingTabNames"
import { walkConfirmAnswers } from "@/test/confirmWaits"

const closeForceStopClosing = vi.fn()
const forceStopClosing = vi.fn()

let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    closeForceStopClosing: () => closeForceStopClosing(),
    forceStopClosing: (...args: unknown[]) => forceStopClosing(...args),
  }
})

installBootStubs()
const { ConfirmForceStopClosingDialog } = await import("./ConfirmForceStopClosingDialog")

const STANDALONE = { kind: "standalone", cwd_label: "~" } as const

function closing(id: string, rowId = "trow-1"): ClosingTerminalView {
  return {
    id,
    owner: STANDALONE,
    label: `Terminal ${id}`,
    sort_order: 0,
    created_at: "",
    row: { id: rowId, open_tabs_before: 0 },
  }
}

const agent = {
  id: "s1",
  title: "fix-auth",
  workspace: {
    kind: "managed",
    project_id: "p1",
    branch_name: "fix-auth",
    initial_branch: "fix-auth",
    branch_provenance: "created",
    source_branch: "main",
    worktree_path: "/wt",
  },
  slot_tab_id: "s1",
  tabs: [{ id: "s1", provider: "codex", order: 0, created_at_ms: 1, has_live_process: true }],
  closing_tabs: [
    { id: "b2", provider: "codex", label: "codex 2", created_at_ms: 2, open_tabs_before: 1 },
  ],
} as unknown as SessionView

function seed(target: ForceStopClosingTarget | null, closingTerminals: ClosingTerminalView[] = []) {
  mockState = {
    forceStopClosingTarget: target,
    spine: { projects: [], sessions: [agent], terminals: [], closing_terminals: closingTerminals },
    bootstrap: null,
  } as unknown as DuxState
}

beforeEach(() => {
  closeForceStopClosing.mockClear()
  forceStopClosing.mockClear()
})

afterEach(cleanup)

describe("ConfirmForceStopClosingDialog", () => {
  it("asks about a closing terminal by name, says what is lost, and opens on Cancel", async () => {
    seed({ kind: "terminal", terminalId: "t1" }, [closing("t1")])
    render(<ConfirmForceStopClosingDialog />)
    const dialog = await screen.findByRole("dialog")
    expect(within(dialog).getByText("Terminal t1", { selector: "code" })).toBeTruthy()
    expect(dialog.textContent).toContain("Force-stop terminal Terminal t1?")
    expect(dialog.textContent).toContain(
      "It is already closing. dux stops it now instead of waiting for it to exit, and anything still running in it is gone.",
    )
    const cancel = within(dialog).getByRole("button", { name: "Cancel" })
    await waitFor(() => expect(document.activeElement).toBe(cancel))
    fireEvent.click(cancel)
    expect(forceStopClosing).not.toHaveBeenCalled()
    expect(closeForceStopClosing).toHaveBeenCalled()
  })

  it("counts the closing tabs of a row it force-stops", async () => {
    seed({ kind: "row", rowId: "trow-1" }, [closing("t1"), closing("t2"), closing("t3", "trow-9")])
    render(<ConfirmForceStopClosingDialog />)
    expect((await screen.findByRole("dialog")).textContent).toContain(
      "Force-stop terminal Terminal t1 and its other tab?",
    )
  })

  it("asks about a closing tab by the name its strip shows", async () => {
    seed({ kind: "tab", sessionId: "s1", tabId: "b2" })
    render(<ConfirmForceStopClosingDialog />)
    const dialog = await screen.findByRole("dialog")
    expect(dialog.textContent).toContain("Force-stop the Codex 2 tab on fix-auth?")
    expect(dialog.textContent).toContain(
      "It is already closing. dux stops its program now instead of waiting for it to exit.",
    )
  })

  it.each([
    ["the labels the server sends", true],
    ["no labels from the server", false],
  ])("names each closing tab by the one rule, with %s", async (_, labels) => {
    for (const id of ["b", "c"] as const) {
      mockState = {
        forceStopClosingTarget: { kind: "tab", sessionId: "s1", tabId: id },
        spine: { projects: [], sessions: [closingTabNamesSession(labels)], terminals: [] },
        bootstrap: null,
      } as unknown as DuxState
      const view = render(<ConfirmForceStopClosingDialog />)
      expect((await screen.findByRole("dialog")).textContent).toContain(
        `Force-stop the ${CLOSING_TAB_NAMES[id]} tab on feat-x?`,
      )
      view.unmount()
    }
  })

  it("sends the force-stop on confirm, and stays open with dux's refusal", async () => {
    seed({ kind: "terminal", terminalId: "t1" }, [closing("t1")])
    render(<ConfirmForceStopClosingDialog />)
    await walkConfirmAnswers({
      confirm: "Force-stop",
      send: forceStopClosing,
      closed: closeForceStopClosing,
    })
    expect(forceStopClosing).toHaveBeenCalledWith({ kind: "terminal", terminalId: "t1" }, null)
  })

  it("says what is lost in a red callout", async () => {
    seed({ kind: "terminal", terminalId: "t1" }, [closing("t1")])
    render(<ConfirmForceStopClosingDialog />)
    const read = calloutAround(await screen.findByText(/It is already closing/))
    expect(read?.tone).toBe("danger")
  })

  it("closes itself when the row it would stop gains a tab while it is open, so it never stops more than it said", async () => {
    seed(
      { kind: "row", rowId: "trow-1", rowTabs: ["t1", "t2"] },
      [closing("t1"), closing("t2")],
    )
    const { rerender } = render(<ConfirmForceStopClosingDialog />)
    await screen.findByRole("dialog")
    // Another device opens a tab in the row.
    mockState = {
      ...mockState,
      spine: {
        ...mockState.spine!,
        terminals: [
          {
            id: "t4",
            owner: STANDALONE,
            label: "Terminal t4",
            has_output: false,
            working: false,
            typing: false,
            foreground_cmd: null,
            sort_order: 0,
            created_at: "",
            updated_at: "",
            list_after: null,
            row: { id: "trow-1", tab_index: 0, tab_count: 1 },
          },
        ],
      },
    } as DuxState
    rerender(<ConfirmForceStopClosingDialog />)
    await waitFor(() => expect(closeForceStopClosing).toHaveBeenCalled())
    expect(forceStopClosing).not.toHaveBeenCalled()
  })

  it("closes itself when one of the row's closing tabs leaves while it is open", async () => {
    seed(
      { kind: "row", rowId: "trow-1", rowTabs: ["t1", "t2"] },
      [closing("t1"), closing("t2")],
    )
    const { rerender } = render(<ConfirmForceStopClosingDialog />)
    await screen.findByRole("dialog")
    seed({ kind: "row", rowId: "trow-1", rowTabs: ["t1", "t2"] }, [closing("t1")])
    rerender(<ConfirmForceStopClosingDialog />)
    await waitFor(() => expect(closeForceStopClosing).toHaveBeenCalled())
  })

  it("closes itself once what it would stop is gone", () => {
    seed({ kind: "terminal", terminalId: "t1" })
    render(<ConfirmForceStopClosingDialog />)
    expect(screen.queryByRole("dialog")).toBeNull()
    expect(closeForceStopClosing).toHaveBeenCalled()
  })
})
