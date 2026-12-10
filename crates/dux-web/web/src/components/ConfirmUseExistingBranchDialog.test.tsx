// @vitest-environment jsdom
import { readFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"

import { afterEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react"

import {
  closeExistingBranch,
  confirmCreateWithExistingBranch,
  type DuxState,
} from "@/lib/store"

let mockState: DuxState
vi.mock("@/lib/store", () => ({
  useDux: () => mockState,
  closeExistingBranch: vi.fn(),
  confirmCreateWithExistingBranch: vi.fn(),
}))

import { ConfirmUseExistingBranchDialog } from "@/components/ConfirmUseExistingBranchDialog"
import { walkConfirmAnswers } from "@/test/confirmWaits"

afterEach(() => cleanup())

describe("ConfirmUseExistingBranchDialog", () => {
  // Attaching adopts the branch's history and destroys nothing, so it is the
  // primary action: no red button and no greyed backdrop behind the card.
  it("asks with a primary action, not a destructive one", () => {
    mockState = {
      existingBranchTarget: { name: "fix-auth", location: "remote" },
    } as unknown as DuxState
    render(<ConfirmUseExistingBranchDialog />)

    expect(screen.getByText(/already exists/).textContent).toContain(
      "already exists on the remote (origin)",
    )
    const attach = screen.getByRole("button", { name: "Attach to branch" })
    expect(attach.className).toContain("bg-primary")
    expect(attach.className).not.toContain("bg-destructive")
    expect(document.querySelector(".backdrop-grayscale")).toBeNull()

    vi.mocked(confirmCreateWithExistingBranch).mockReturnValueOnce(new Promise(() => {}))
    fireEvent.click(attach)
    expect(confirmCreateWithExistingBranch).toHaveBeenCalledTimes(1)
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }))
    expect(closeExistingBranch).toHaveBeenCalled()
  })

  it("loads while dux answers, stays open with dux's sentence when refused, and closes once it went", async () => {
    vi.mocked(confirmCreateWithExistingBranch).mockClear()
    vi.mocked(closeExistingBranch).mockClear()
    mockState = {
      existingBranchTarget: { projectId: "p1", name: "fix-auth", location: "local" },
    } as unknown as DuxState
    render(<ConfirmUseExistingBranchDialog />)
    await walkConfirmAnswers({
      confirm: "Attach to branch",
      send: vi.mocked(confirmCreateWithExistingBranch),
      closed: vi.mocked(closeExistingBranch),
    })
  })

  // `confirmCreateWithExistingBranch` reads the store's own target, so its
  // answer to a gone project is shown in `restActionsStore.test.ts`.
  it("closes when the answer is that the project no longer exists", async () => {
    vi.mocked(closeExistingBranch).mockClear()
    mockState = {
      existingBranchTarget: { projectId: "p1", name: "fix-auth", location: "local" },
    } as unknown as DuxState
    render(<ConfirmUseExistingBranchDialog />)
    vi.mocked(confirmCreateWithExistingBranch).mockResolvedValueOnce({
      kind: "gone",
      message: "The project no longer exists, so nothing was done.",
    })
    fireEvent.click(screen.getByRole("button", { name: "Attach to branch" }))
    await vi.waitFor(() => expect(closeExistingBranch).toHaveBeenCalled())
  })

  // The sentence's branch name is a chip, so it never reads as one of dux's
  // own words: the reader can see where the name starts and ends.
  it("draws the branch name as a name chip", () => {
    mockState = {
      existingBranchTarget: { projectId: "p1", name: "fix-auth", location: "local" },
    } as unknown as DuxState
    render(<ConfirmUseExistingBranchDialog />)
    const sentence = screen.getByText(/already exists/)
    const chips = within(sentence).getAllByText("fix-auth")
    expect(chips).toHaveLength(1)
    expect(chips[0].tagName).toBe("CODE")
    expect(chips[0].getAttribute("data-slot")).toBe("inline-code")
  })

  // The sentence is dux's, not this dialog's: `attach_body_prose` in dux-core
  // builds it for the terminal UI too, and the shared fixture holds both
  // surfaces to the same words and the same name.
  it("says dux's shared sentence about the branch it would attach to", () => {
    type Segment = string | { name: string; quoted: boolean }
    type SharedCase = {
      what: string
      sentence: string
      args: Record<string, unknown>
      segments: Segment[]
    }
    const fixture = JSON.parse(
      readFileSync(
        join(
          dirname(fileURLToPath(import.meta.url)),
          "../../../../dux-core/tests/fixtures/prose_cross_language.json",
        ),
        "utf8",
      ),
    ) as { cases: SharedCase[] }
    const cases = fixture.cases.filter(
      (c) => c.sentence === "use_existing_branch_body",
    )
    // Both places a branch is found, since the sentence says where it is.
    expect(cases).toHaveLength(2)
    for (const shared of cases) {
      const name = shared.args.branch as string
      const location = shared.args.location as "remote" | "local"
      mockState = {
        existingBranchTarget: { projectId: "p1", name, location },
      } as unknown as DuxState
      render(<ConfirmUseExistingBranchDialog />)
      const sentence = shared.segments
        .map((segment) => (typeof segment === "string" ? segment : segment.name))
        .join("")
      expect(screen.getByText(/already exists/).textContent).toBe(sentence)
      cleanup()
    }
  })
})
