// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"

import type { CreateAgentTarget, DuxState } from "@/lib/store"

let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return { ...actual, useDux: () => mockState }
})

function installBootStubs() {
  const values = new Map<string, string>()
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => values.set(key, String(value)),
    removeItem: (key: string) => values.delete(key),
    clear: () => values.clear(),
  })
  vi.stubGlobal(
    "fetch",
    vi.fn(() => Promise.reject(new Error("offline test"))),
  )
}
installBootStubs()
// Loaded at collection, where no test timeout applies: the first load of the
// dialog and the store behind it is the slowest step in the file, and inside
// a test it is charged to whichever case happens to run first.
const { CreateAgentDialog } = await import("./CreateAgentDialog")
const { getSnapshot } = await import("@/lib/store")

const project = { id: "p1", name: "acme" }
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

function seed(target: CreateAgentTarget, overrides: Partial<DuxState> = {}) {
  mockState = {
    createAgentTarget: target,
    createAgentDraft: "",
    createAgentRandomize: false,
    createAgentCopyChanges: false,
    createAgentNamePending: false,
    createAgentPrInput: "",
    createAgentPrResolving: false,
    createAgentPrError: null,
    createAgentRefusal: null,
    createAgentReviewCopy: null,
    spine: { projects: [project], sessions: [session] },
    ...overrides,
  } as unknown as DuxState
}

beforeEach(() => {
  installBootStubs()
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
    callback(0)
    return 0
  })
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe("CreateAgentDialog", () => {
  it("renders new-agent controls for a project", async () => {
    seed({ kind: "new", projectId: "p1" })
    render(<CreateAgentDialog />)

    expect(screen.getByRole("heading").textContent).toBe("New agent in acme")
    expect(screen.getByText("acme", { selector: "code" })).toBeTruthy()
    expect(screen.getByRole("button", { name: "Create agent" })).toBeTruthy()
    expect(
      screen.getByText("Copy uncommitted changes from the project checkout"),
    ).toBeTruthy()
    expect(screen.getByText("Use randomized pet name")).toBeTruthy()

    fireEvent.change(screen.getByRole("textbox"), {
      target: { value: "my agent" },
    })
    expect(getSnapshot().createAgentDraft).toBe("my-agent")
  })

  it("names how many files the checkout has uncommitted on the copy box", async () => {
    seed({ kind: "new", projectId: "p1" }, { createAgentUncommittedFiles: 3 } as Partial<DuxState>)
    render(<CreateAgentDialog />)
    expect(
      screen.getByText("Copy uncommitted changes from the project checkout (3 files)"),
    ).toBeTruthy()
  })

  it("warns in a pill of a start from the local branch only while the copy box is ticked", async () => {
    const warning = [
      "The agent will start from the local ",
      { name: "main", quoted: true },
      ", behind origin.",
    ]
    seed(
      { kind: "new", projectId: "p1" },
      { createAgentCopyChanges: true, createAgentCopyWarning: warning } as Partial<DuxState>,
    )
    render(<CreateAgentDialog />)
    const pill = screen.getByText(/The agent will start from the local/).closest("[role=status]")
    expect(pill).not.toBeNull()
    expect(pill!.textContent).toBe("The agent will start from the local main, behind origin.")
    expect(screen.getByText("main", { selector: "code" })).toBeTruthy()
    cleanup()

    seed(
      { kind: "new", projectId: "p1" },
      { createAgentCopyChanges: false, createAgentCopyWarning: warning } as Partial<DuxState>,
    )
    render(<CreateAgentDialog />)
    expect(screen.queryByText(/The agent will start from the local/)).toBeNull()
  })

  it("does not warn of a start from the local branch once the create attaches to an existing branch", async () => {
    const warning = [
      "The agent will start from the local ",
      { name: "main", quoted: true },
      ", behind origin.",
    ]
    seed(
      { kind: "new", projectId: "p1" },
      {
        createAgentCopyChanges: true,
        createAgentCopyWarning: warning,
        existingBranchTarget: {
          projectId: "p1",
          name: "feature",
          copyChanges: true,
          location: "local",
        },
      } as Partial<DuxState>,
    )
    render(<CreateAgentDialog />)
    expect(screen.queryByText(/The agent will start from the local/)).toBeNull()
  })

  it("requires a branch name when forking", async () => {
    seed({ kind: "fork", sessionId: "s1" })
    render(<CreateAgentDialog />)

    expect(screen.getByRole("heading").textContent).toBe("Fork quacky-mallard")
    expect(
      screen.getByText("quacky-mallard", { selector: "code" }),
    ).toBeTruthy()
    expect(screen.getByPlaceholderText("Branch name")).toBeTruthy()
    expect(screen.getByRole("textbox", { name: "Branch name" })).toBeTruthy()
    expect(
      (screen.getByRole("button", { name: "Fork agent" }) as HTMLButtonElement)
        .disabled,
    ).toBe(true)
  })

  it("renders reference-first PR resolution and its inline error", async () => {
    seed(
      { kind: "pr", projectId: null },
      { createAgentPrError: "That repository is not open." },
    )
    render(<CreateAgentDialog />)

    expect(screen.getByText("New agent from PR")).toBeTruthy()
    expect(screen.getByLabelText("GitHub pull request")).toBeTruthy()
    expect(screen.getByRole("alert").textContent).toBe(
      "That repository is not open.",
    )
    const choose = screen.getByRole("button", { name: "or choose an existing project" })
    // It leads on within the dialog, so it is an outlined button, never a link.
    expect(choose.className.split(" ")).not.toContain("underline")
    expect(choose.className.split(" ")).toContain("border-border")
  })

  it("names its one box for a screen reader and reads the branch rules with it", async () => {
    seed({ kind: "new", projectId: "p1" })
    render(<CreateAgentDialog />)
    const name = screen.getByRole("textbox", { name: "Branch name (optional)" })
    expect(screen.queryByText("Branch name (optional)")).toBeNull()
    expect(document.getElementById(name.getAttribute("aria-describedby")!)?.textContent).toBe(
      "Any name git accepts for a branch. This becomes the branch name.",
    )
  })

  it("labels both boxes over a pull request, and reads its refusal with the pull request's", async () => {
    seed({ kind: "pr", projectId: null }, { createAgentPrError: "That repository is not open." })
    render(<CreateAgentDialog />)
    const pr = screen.getByRole("textbox", { name: "GitHub pull request" })
    expect((screen.getByText("GitHub pull request") as HTMLLabelElement).control).toBe(pr)
    expect(pr.getAttribute("aria-invalid")).toBe("true")
    expect(document.getElementById(pr.getAttribute("aria-describedby")!)?.textContent).toBe("That repository is not open.")
    const name = screen.getByRole("textbox", { name: "Branch name (optional)" }) as HTMLInputElement
    expect(name.placeholder).toBe("")
  })

  it("holds Create back until the review copy box is ticked", async () => {
    const reviewCopy = {
      warned: "diverged:pr-head-review",
      warning: ["Pushes would land on ", { name: "pr-head-review", quoted: true }, "."],
      agreed: false,
    }
    seed(
      { kind: "pr", projectId: "p1" },
      { createAgentPrInput: "#42", createAgentReviewCopy: reviewCopy },
    )
    const { rerender } = render(<CreateAgentDialog />)

    expect(screen.getByText("pr-head-review", { selector: "code" })).toBeTruthy()
    const create = () =>
      screen.getByRole("button", { name: "Create from PR" }) as HTMLButtonElement
    expect(create().disabled).toBe(true)
    const box = screen.getByRole("checkbox", { name: "Create a review copy" })
    expect(box.getAttribute("aria-checked")).toBe("false")

    seed(
      { kind: "pr", projectId: "p1" },
      {
        createAgentPrInput: "#42",
        createAgentReviewCopy: { ...reviewCopy, agreed: true },
      },
    )
    rerender(<CreateAgentDialog />)
    expect(create().disabled).toBe(false)
  })
})
