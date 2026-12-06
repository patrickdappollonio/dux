// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"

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
})
