// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"

import type { DuxState } from "@/lib/store"
import type { SessionView } from "@/lib/types"

let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return { ...actual, useDux: () => mockState, addTab: vi.fn(), createTerminal: vi.fn() }
})
vi.mock("@/hooks/use-agent-active-elsewhere", () => ({
  useAgentChangeBlock: () => null,
  useRowDriverLabel: () => null,
  addToAgentBlockHint: () => "",
}))

const { StackNewDialog } = await import("./StackNewDialog")
const store = await import("@/lib/store")

afterEach(() => cleanup())

function seed(workspace: unknown) {
  mockState = {
    spine: { sessions: [], projects: [] },
    bootstrap: null,
    createTabInFlight: [],
  } as unknown as DuxState
  return { id: "s1", provider: "claude", tabs: [{}], workspace } as unknown as SessionView
}

describe("StackNewDialog", () => {
  it("draws the default provider's tool mark on the New agent tab row", () => {
    const session = seed({
      kind: "managed",
      project_id: "p1",
      branch_name: "b",
      worktree_path: "/w",
    })
    mockState.bootstrap = {
      provider_drop_paste: {
        claude: { form: "bare", command_name: "claude" },
      },
    } as NonNullable<DuxState["bootstrap"]>
    render(<StackNewDialog session={session} open onClose={() => {}} />)
    const row = screen.getByText("New agent tab").closest("button")
    expect(row).toBeTruthy()
    expect(row!.querySelector('[data-provider-mark="claude"]')).toBeTruthy()
    expect(row!.querySelector('[data-provider-mark="robot"]')).toBeNull()
  })

  it("says folder for a standalone agent and worktree for a managed one", () => {
    const folder = seed({ kind: "folder", folder_path: "/home/u/notes", folder_label: "~/notes", repo_status: "no_repo" })
    const { unmount } = render(<StackNewDialog session={folder} open onClose={() => {}} />)
    expect(screen.getByText("Another tab works in the same folder; a terminal opens in its dock.")).toBeTruthy()
    expect(screen.getByText("Opens a shell in this agent's folder, in its dock.")).toBeTruthy()
    unmount()
    const managed = seed({ kind: "managed", project_id: "p1", branch_name: "b", worktree_path: "/w" })
    render(<StackNewDialog session={managed} open onClose={() => {}} />)
    expect(screen.getByText("Another tab works in the same worktree; a terminal opens in its dock.")).toBeTruthy()
  })

  describe("a default provider whose command was not found", () => {
    const withWarning = () => {
      const session = seed({ kind: "managed", project_id: "p1", branch_name: "b", worktree_path: "/w" })
      mockState.bootstrap = {
        provider_warnings: {
          claude: ["The command ", { name: "claude" }, " is not installed or was not detected."],
        },
      } as unknown as NonNullable<DuxState["bootstrap"]>
      render(<StackNewDialog session={session} open onClose={() => {}} />)
      return screen.getByText("New agent tab").closest("button") as HTMLButtonElement
    }

    it("nests no control in the row's button, and a click on the icon starts no tab", () => {
      vi.mocked(store.addTab).mockClear()
      const row = withWarning()
      expect(row.querySelector('[tabindex]:not([tabindex="-1"]), a[href], button, input')).toBeNull()
      fireEvent.click(row.querySelector('[role="img"]') as HTMLElement)
      expect(store.addTab).not.toHaveBeenCalled()
    })

    it("shows the warning to a keyboard on the row", async () => {
      const row = withWarning()
      fireEvent.focus(row)
      await vi.waitFor(() =>
        expect(document.querySelector('[data-slot="tooltip-content"]')?.textContent).toContain(
          "is not installed or was not detected",
        ),
      )
    })
  })
})
