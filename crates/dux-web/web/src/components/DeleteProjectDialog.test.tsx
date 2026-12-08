// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react"

import { answerRead } from "@/lib/jsonRequest"
import { chip } from "@/lib/prose"
import type { DuxState } from "@/lib/store"
import { installBootStubs } from "@/test/bootStubs"

let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    deleteProject: vi.fn(),
    closeDeleteProject: vi.fn(),
  }
})

// The uncommitted-file read is a real HTTP call; stub the one method the
// dialog uses and leave the rest of the client alone.
vi.mock("@/lib/sessionsApi", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/sessionsApi")>()
  return {
    ...actual,
    sessionsApi: { ...actual.sessionsApi, uncommittedFiles: vi.fn() },
  }
})

installBootStubs()
const { DeleteProjectDialog } = await import("./DeleteProjectDialog")
const store = await import("@/lib/store")
const deleteProject = vi.mocked(store.deleteProject)
const closeDeleteProject = vi.mocked(store.closeDeleteProject)
const api = await import("@/lib/sessionsApi")
const uncommittedFiles = vi.mocked(api.sessionsApi.uncommittedFiles)

const project1 = { id: "p1", name: "duck-pond" }
const sessionA = {
  id: "s1",
  workspace: {
    kind: "managed",
    project_id: "p1",
    branch_name: "",
    initial_branch: "",
    branch_provenance: "created",
    source_branch: "",
    worktree_path: "",
  },
}
const sessionB = {
  id: "s2",
  workspace: {
    kind: "managed",
    project_id: "p1",
    branch_name: "",
    initial_branch: "",
    branch_provenance: "created",
    source_branch: "",
    worktree_path: "",
  },
}

function seed(target: string | null, projects: unknown[], sessions: unknown[]) {
  mockState = {
    deleteProjectTarget: target,
    spine: { projects, sessions, terminals: [] },
  } as unknown as DuxState
}

beforeEach(() => {
  installBootStubs()
  deleteProject.mockClear()
  closeDeleteProject.mockClear()
  uncommittedFiles.mockReset()
  uncommittedFiles.mockResolvedValue({
    uncommitted_files: 0,
    uncommitted_files_error: null,
  })
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe("DeleteProjectDialog", () => {
  it("opens for an existing project and spells out the cascade (agents + worktrees)", () => {
    seed("p1", [project1], [sessionA, sessionB])
    render(<DeleteProjectDialog />)
    expect(screen.getByText("Delete project?")).toBeTruthy()
    expect(screen.getByText(/duck-pond/)).toBeTruthy()
    // The two agents and their worktrees must be named so the user knows what
    // the cascade removes.
    expect(screen.getByText(/2 agents/)).toBeTruthy()
    expect(screen.getByText(/worktrees on disk/)).toBeTruthy()
  })

  it("dispatches the cascade delete on confirm, over who is attached only once they are named", async () => {
    seed("p1", [project1], [sessionA])
    deleteProject.mockResolvedValueOnce([
      {
        surface: "terminal_ui",
        device: "the dux TUI",
        address: null,
        verified: true,
        driving: false,
        target: { kind: "terminal", id: "term-9" },
        key: "k1",
      },
    ])
    render(<DeleteProjectDialog />)
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    expect(deleteProject).toHaveBeenCalledWith("p1", null)
    const override = await screen.findByRole("button", { name: "Delete anyway" })
    expect(screen.getByText("the dux TUI").tagName).toBe("CODE")
    expect(closeDeleteProject).not.toHaveBeenCalled()

    deleteProject.mockResolvedValueOnce(null)
    fireEvent.click(override)
    expect(deleteProject).toHaveBeenLastCalledWith("p1", ["k1"])
    await vi.waitFor(() => expect(closeDeleteProject).toHaveBeenCalled())
  })

  it("closes itself when the target project vanishes mid-open", () => {
    seed("p1", [project1], [sessionA])
    const { rerender } = render(<DeleteProjectDialog />)
    // The project disappears from the live ViewModel (removed elsewhere).
    seed("p1", [], [])
    rerender(<DeleteProjectDialog />)
    expect(closeDeleteProject).toHaveBeenCalled()
  })

  // Once every worktree answers clean there is nothing to say, so no empty body
  // pads the card.
  it("shows no body once every worktree is clean", async () => {
    seed("p1", [project1], [sessionA])
    render(<DeleteProjectDialog />)
    expect(document.querySelector('[data-slot="modal-body"]')).not.toBeNull()
    await vi.waitFor(() =>
      expect(document.querySelector('[data-slot="modal-body"]')).toBeNull(),
    )
  })

  // Every worktree the cascade removes is asked about on its own: one line per
  // agent with uncommitted files or a failed look, the agent as a chip, quiet
  // while git is asked, and nothing for a clean worktree.
  it("says per agent worktree how many uncommitted files go with the project", async () => {
    const titled = (session: typeof sessionA, title: string) => ({
      ...session,
      title,
    })
    const answers: Record<string, (wire: unknown) => void> = {}
    uncommittedFiles.mockImplementation(
      (id) =>
        new Promise((resolve) => (answers[id] = resolve as (wire: unknown) => void)),
    )
    seed(
      "p1",
      [project1],
      [
        titled(sessionA, "dirty-duck"),
        titled(sessionB, "clean-duck"),
        titled({ ...sessionB, id: "s3" }, "stuck-duck"),
      ],
    )
    render(<DeleteProjectDialog />)
    const looking = screen.getByText(
      (_, el) =>
        el?.tagName === "P" &&
        el.textContent === "Looking for uncommitted files in dirty-duck…",
    )
    expect(looking.className).toContain("text-muted-foreground")
    expect(uncommittedFiles.mock.calls.map(([id]) => id)).toEqual(["s1", "s2", "s3"])
    // Counting holds nothing: Delete is live while git is asked.
    expect(
      screen.getByRole("button", { name: "Delete" }).hasAttribute("disabled"),
    ).toBe(false)

    await act(async () => {
      answers.s1({ uncommitted_files: 3, uncommitted_files_error: null })
      answers.s2({ uncommitted_files: 0, uncommitted_files_error: null })
      answers.s3({ uncommitted_files: null, uncommitted_files_error: "git timed out" })
    })
    const lines = [...document.querySelectorAll("p")]
      .map((p) => p.textContent)
      .filter((text) => text?.includes("committed"))
    expect(lines).toEqual([
      "3 files in dirty-duck aren't committed and will be deleted.",
    ])
    const warning = screen.getByText(
      (_, el) => el?.tagName === "P" && (el.textContent ?? "").startsWith("3 files"),
    )
    expect(warning.className).toContain("text-destructive")
    expect(warning.querySelector("svg")).toBeNull()
    // A failed look is dux's failure, drawn as the error block with its icon,
    // and not announced: the dialog opened with it.
    const failedText =
      "dux could not look for uncommitted files in stuck-duck (git timed out); check it before deleting it."
    const failed = screen
      .getAllByText((_, el) => el?.textContent === failedText && el.querySelector("svg") !== null)
      .at(-1)!
    const icon = failed.querySelector("svg")!
    expect(icon.getAttribute("class")).toContain("lucide-circle-alert")
    expect(icon.getAttribute("aria-hidden")).toBe("true")
    expect([...failed.querySelectorAll("code")].map((c) => c.textContent)).toEqual(["stuck-duck"])
    expect(screen.queryByRole("alert")).toBeNull()
    expect([...warning.querySelectorAll("code")].map((c) => c.textContent)).toEqual([
      "dirty-duck",
    ])
  })

  it("shows a failed uncommitted-files read with dux's sentence and chips once across agents", async () => {
    const { SessionsApiError } = await import("@/lib/sessionsApi")
    const titled = (session: typeof sessionA, title: string) => ({
      ...session,
      title,
    })
    const engineDown = ["dux's engine is not running for ", chip("duck-pond"), "."]
    uncommittedFiles.mockRejectedValue(
      new SessionsApiError("dux's engine is not running for duck-pond.", 503, null, {
        ...answerRead(null),
        kind: "no-answer",
        reason: "not-sent",
        said: engineDown,
      }),
    )
    seed("p1", [project1], [titled(sessionA, "first-duck"), titled(sessionB, "second-duck")])
    render(<DeleteProjectDialog />)
    const text = "dux's engine is not running for duck-pond."
    const blocks = await vi.waitFor(() => {
      const found = [...document.querySelectorAll("div.wrap-break-word")].filter(
        (el) => el.textContent === text,
      )
      expect(found.length).toBeGreaterThan(0)
      return found
    })
    expect(blocks).toHaveLength(1)
    expect([...blocks[0].querySelectorAll("code")].map((c) => c.textContent)).toEqual(["duck-pond"])
  })
})
