// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"

import type { DuxState } from "@/lib/store"
import type { TerminalView } from "@/lib/types"
import { installBootStubs } from "@/test/bootStubs"
import { calloutAround } from "@/test/callout"
import { expectClosesWhenGone, walkConfirmAnswers } from "@/test/confirmWaits"

let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    deleteTerminal: vi.fn(),
    deleteTerminalRow: vi.fn(),
    closeDeleteTerminal: vi.fn(),
    closeDeleteTerminalRow: vi.fn(),
  }
})

// The real store boots on import (localStorage + bootstrap fetch). jsdom doesn't
// provide those as bare globals, so stub them before the component loads.
installBootStubs()
const { ConfirmDeleteTerminalDialog, ConfirmDeleteTerminalRowDialog } = await import(
  "./ConfirmDeleteTerminalDialog"
)
const store = await import("@/lib/store")
const actual = await vi.importActual<typeof import("@/lib/store")>("@/lib/store")
const { RowReasonContext } = await import("@/components/modal/rowReason")
const { useRowChangeReason } = await import("@/hooks/use-agent-active-elsewhere")
const { registerPaneCover, resetPaneCovers } = await import("@/lib/paneCover")

function term(overrides: Partial<TerminalView>): TerminalView {
  return {
    id: "term-1",
    owner: { kind: "session", session_id: "s1" },
    label: "Terminal 1",
    has_output: true,
    foreground_cmd: null,
    ...overrides,
  } as TerminalView
}

function seed(terminal: TerminalView) {
  mockState = {
    deleteTerminalTarget: terminal.id,
    spine: {
      sessions: [{ id: "s1" }],
      projects: [{ id: "p1" }],
      terminals: [terminal],
    },
  } as unknown as DuxState
}

function seedProjectTerminal(terminal: TerminalView) {
  mockState = {
    deleteTerminalTarget: terminal.id,
    spine: {
      sessions: [{ id: "s1" }],
      projects: [{ id: "p1" }],
      terminals: [
        { ...terminal, owner: { kind: "project", project_id: "p1" } },
      ],
    },
  } as unknown as DuxState
}

beforeEach(() => {
  installBootStubs()
})

afterEach(() => {
  cleanup()
  resetPaneCovers()
  vi.unstubAllGlobals()
})

describe("ConfirmDeleteTerminalDialog", () => {
  it("warns that the running app will be killed when one is detected", () => {
    seed(term({ foreground_cmd: "vim" }))
    render(<ConfirmDeleteTerminalDialog />)
    expect(
      screen.getByText(/is running in this terminal and will be killed/),
    ).toBeTruthy()
    expect(screen.getByText("vim")).toBeTruthy()
  })

  // Closing kills the app, so it is said in the shared callout, red; it is
  // there when the dialog opens, so a note and not an alert.
  it("says the running app will be killed in a danger callout", () => {
    seed(term({ foreground_cmd: "vim" }))
    render(<ConfirmDeleteTerminalDialog />)
    const read = calloutAround(screen.getByText(/is running in this terminal and will be killed/))
    expect(read?.tone).toBe("danger")
    expect(read?.role).toBe("note")
  })

  it("opens and STAYS open for a project-owned terminal", () => {
    // A session-only owner scan resolves a project terminal to `undefined`,
    // and the vanished-target guard would close the dialog the instant it
    // opened.
    seedProjectTerminal(term({ id: "pt-1", label: "Terminal 3" }))
    render(<ConfirmDeleteTerminalDialog />)
    expect(screen.getByRole("heading").textContent).toBe("Close Terminal 3?")
    expect(screen.getByText("Terminal 3").tagName).toBe("CODE")
    expect(screen.getByText("Close terminal")).toBeTruthy()
  })

  it("warns about a project terminal's running app too", () => {
    seedProjectTerminal(term({ id: "pt-1", foreground_cmd: "htop" }))
    render(<ConfirmDeleteTerminalDialog />)
    expect(
      screen.getByText(/is running in this terminal and will be killed/),
    ).toBeTruthy()
    expect(screen.getByText("htop")).toBeTruthy()
  })

  it("shows no kill warning when only the shell is running", () => {
    // The bare shell is not an app worth warning about, so an idle terminal
    // confirms with just the title and no "will be killed" line.
    seed(term({ foreground_cmd: null }))
    render(<ConfirmDeleteTerminalDialog />)
    expect(screen.getByRole("heading").textContent).toBe("Close Terminal 1?")
    expect(screen.getByText("Terminal 1").tagName).toBe("CODE")
    expect(screen.queryByText(/will be killed/)).toBeNull()
  })

  // Refused because somebody else is attached, the dialog names them and only
  // Close terminal anyway asks to go ahead over them.
  it("names who is attached when the close is refused, and closes over them only through the override", async () => {
    seedProjectTerminal(term({}))
    const deleteTerminal = vi.mocked(store.deleteTerminal)
    deleteTerminal.mockResolvedValueOnce({
      kind: "attached",
      blockers: [
        {
          surface: "browser",
          device: null,
          address: "192.0.2.7",
          verified: false,
          driving: false,
          target: { kind: "terminal", id: "term-1" },
          key: "k1",
        },
      ],
      message: "Somebody is attached.",
    })
    render(<ConfirmDeleteTerminalDialog />)

    fireEvent.click(screen.getByRole("button", { name: "Close terminal" }))
    expect(deleteTerminal).toHaveBeenCalledWith("term-1", null)
    const override = await screen.findByRole("button", {
      name: "Close terminal anyway",
    })
    expect(
      screen.getByText(/a browser at 192\.0\.2\.7 \(unverified\), lost its connection while in terminal/),
    ).toBeTruthy()

    deleteTerminal.mockResolvedValueOnce({ kind: "went" })
    fireEvent.click(override)
    expect(deleteTerminal).toHaveBeenLastCalledWith("term-1", ["k1"])
  })

  it("loads while dux answers, stays open with dux's sentence when refused, and closes once it went", async () => {
    seed(term({}))
    const send = vi.mocked(store.deleteTerminal)
    send.mockClear()
    const closed = vi.mocked(store.closeDeleteTerminal)
    closed.mockClear()
    render(<ConfirmDeleteTerminalDialog />)
    await walkConfirmAnswers({ confirm: "Close terminal", send, closed })
  })

  // `deleteTerminal` finds the terminal's owner in the store's own workspace,
  // so its answer to a gone terminal is shown in `restActionsStore.test.ts`.
  it("closes when the answer is that the terminal no longer exists", async () => {
    seed(term({}))
    const closed = vi.mocked(store.closeDeleteTerminal)
    closed.mockClear()
    render(<ConfirmDeleteTerminalDialog />)
    vi.mocked(store.deleteTerminal).mockResolvedValueOnce({ kind: "gone", message: null })
    fireEvent.click(screen.getByRole("button", { name: "Close terminal" }))
    await vi.waitFor(() => expect(closed).toHaveBeenCalled())
  })

  // Closing changes the terminal's row, so the dialog cannot be confirmed over
  // a row this device does not drive, even when it opened before the card came up.
  it("cannot close a terminal whose row this device does not drive", () => {
    seedProjectTerminal(term({}))
    registerPaneCover("term-1", "card", { row: "terminal:term-1", driver: "nobody" })
    vi.mocked(store.deleteTerminal).mockClear()
    render(
      <RowReasonContext.Provider value={useRowChangeReason}>
        <ConfirmDeleteTerminalDialog />
      </RowReasonContext.Provider>,
    )
    const button = screen.getByRole("button", { name: "Close terminal" }) as HTMLButtonElement
    expect(button.disabled).toBe(true)
    fireEvent.click(button)
    expect(vi.mocked(store.deleteTerminal)).not.toHaveBeenCalled()
  })
})

describe("ConfirmDeleteTerminalRowDialog", () => {
  function seedRow(rowId: string, foregrounds: (string | null)[]) {
    mockState = {
      deleteTerminalRowTarget: rowId,
      spine: {
        sessions: [],
        projects: [],
        terminals: foregrounds.map((fg, i) =>
          term({
            id: `st-${i + 1}`,
            label: `Terminal ${i + 1}`,
            owner: { kind: "standalone", cwd_label: "~" },
            foreground_cmd: fg,
            row: { id: "trow-1", tab_index: i, tab_count: foregrounds.length },
          }),
        ),
      },
    } as unknown as DuxState
  }

  it("says how many tabs close, names the row, and warns of each running app", () => {
    seedRow("trow-1", [null, "vim", "htop"])
    render(<ConfirmDeleteTerminalRowDialog />)
    expect(screen.getByRole("heading").textContent).toBe("Close all 3 tabs of Terminal 1?")
    expect(screen.getByText("Terminal 1").tagName).toBe("CODE")
    expect(screen.getByText("vim")).toBeTruthy()
    expect(screen.getByText("htop")).toBeTruthy()
    expect(screen.getAllByText(/will be killed/)).toHaveLength(2)
  })

  it("says every running app in one danger callout, not a box for each", () => {
    seedRow("trow-1", [null, "vim", "htop"])
    render(<ConfirmDeleteTerminalRowDialog />)
    const [first, second] = screen.getAllByText(/will be killed/)
    const read = calloutAround(first!)
    expect(read?.tone).toBe("danger")
    expect(read?.role).toBe("note")
    expect(calloutAround(second!)?.element).toBe(read?.element)
  })

  it("closes the whole row with one request on confirm", () => {
    seedRow("trow-1", [null, null])
    vi.mocked(store.deleteTerminalRow).mockClear()
    vi.mocked(store.deleteTerminalRow).mockResolvedValueOnce({ kind: "went" })
    render(<ConfirmDeleteTerminalRowDialog />)
    fireEvent.click(screen.getByRole("button", { name: "Close 2 tabs" }))
    expect(vi.mocked(store.deleteTerminalRow)).toHaveBeenCalledWith("trow-1", null, false)
  })

  describe("with some of its tabs already closing", () => {
    function withClosing(closing: number) {
      seedRow("trow-1", [null, "vim"])
      Object.assign(mockState.spine!, {
        closing_terminals: Array.from({ length: closing }, (_, i) => ({
          id: `cl-${i}`,
          owner: { kind: "standalone", cwd_label: "~" },
          label: `Terminal ${i + 7}`,
          sort_order: 0,
          created_at: "",
          updated_at: "",
          foreground_cmd: null,
          row: { id: "trow-1", open_tabs_before: 0 },
        })),
      })
    }

    it("counts them among the tabs it closes and says it force-stops them", () => {
      withClosing(2)
      render(<ConfirmDeleteTerminalRowDialog />)
      expect(screen.getByRole("heading").textContent).toBe("Close all 4 tabs of Terminal 1?")
      const said = screen.getByText(
        "2 of them are already closing; closing the row force-stops them.",
      )
      expect(calloutAround(said)?.tone).toBe("danger")
      expect(screen.getByRole("button", { name: "Close 4 tabs" })).toBeTruthy()
    })

    it("says one in words, and sends the close with the force-stop", () => {
      withClosing(1)
      vi.mocked(store.deleteTerminalRow).mockClear()
      vi.mocked(store.deleteTerminalRow).mockResolvedValueOnce({ kind: "went" })
      render(<ConfirmDeleteTerminalRowDialog />)
      expect(
        screen.getByText("One of them is already closing; closing the row force-stops it."),
      ).toBeTruthy()
      fireEvent.click(screen.getByRole("button", { name: "Close 3 tabs" }))
      expect(vi.mocked(store.deleteTerminalRow)).toHaveBeenCalledWith("trow-1", null, true)
    })
  })

  it("loads while dux answers, stays open with dux's sentence when refused, and closes once it went", async () => {
    seedRow("trow-1", [null, null])
    const send = vi.mocked(store.deleteTerminalRow)
    send.mockClear()
    const closed = vi.mocked(store.closeDeleteTerminalRow)
    closed.mockClear()
    render(<ConfirmDeleteTerminalRowDialog />)
    await walkConfirmAnswers({ confirm: "Close 2 tabs", send, closed })
  })

  it("closes when dux answers that the row no longer exists", async () => {
    seedRow("trow-1", [null, null])
    const closed = vi.mocked(store.closeDeleteTerminalRow)
    closed.mockClear()
    render(<ConfirmDeleteTerminalRowDialog />)
    await expectClosesWhenGone({
      confirm: "Close 2 tabs",
      send: vi.mocked(store.deleteTerminalRow),
      real: actual.deleteTerminalRow,
      route: "/api/v1/terminal-rows/trow-1",
      subject: "terminal-row",
      closed,
    })
  })

  it("keeps its words right as the row's tab count drops to one while it is open", () => {
    seedRow("trow-1", [null, null])
    const { rerender } = render(<ConfirmDeleteTerminalRowDialog />)
    expect(screen.getByRole("heading").textContent).toBe("Close all 2 tabs of Terminal 1?")
    seedRow("trow-1", [null])
    rerender(<ConfirmDeleteTerminalRowDialog />)
    expect(screen.getByRole("heading").textContent).toBe("Close Terminal 1?")
    expect(screen.getByRole("button", { name: "Close terminal" })).toBeTruthy()
  })

  it("names the right app in each of two tabs with the same label", () => {
    seedRow("trow-1", ["vim", "htop"])
    for (const t of mockState.spine!.terminals) t.label = "Terminal 1"
    // React says when two lines share a key, because it may then drop or
    // repeat one of them as they change.
    const errors = vi.spyOn(console, "error").mockImplementation(() => {})
    const { rerender } = render(<ConfirmDeleteTerminalRowDialog />)
    mockState.spine!.terminals[0].foreground_cmd = null
    rerender(<ConfirmDeleteTerminalRowDialog />)
    const keyErrors = errors.mock.calls.filter((args) => String(args[0]).includes("same key"))
    errors.mockRestore()
    expect(keyErrors).toEqual([])
    expect(screen.getAllByText(/will be killed/).map((p) => p.textContent)).toEqual([
      "htop is running in Terminal 1 and will be killed.",
    ])
  })

  it("is not up for a row that is gone", () => {
    seedRow("trow-9", [null, null])
    render(<ConfirmDeleteTerminalRowDialog />)
    expect(screen.queryByRole("heading")).toBeNull()
  })
})
