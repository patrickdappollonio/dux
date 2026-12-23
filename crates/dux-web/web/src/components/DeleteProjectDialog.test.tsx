// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react"

import { answerRead } from "@/lib/jsonRequest"
import type { DeleteWorktreesPlan } from "@/lib/projectsApi"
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

// What git says the delete does with each worktree, asked on open.
vi.mock("@/lib/projectsApi", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/projectsApi")>()
  return {
    ...actual,
    projectsApi: { ...actual.projectsApi, deleteWorktreesPlan: vi.fn() },
  }
})

installBootStubs()
const { DeleteProjectDialog } = await import("./DeleteProjectDialog")
const projects = await import("@/lib/projectsApi")
const deleteWorktreesPlan = vi.mocked(projects.projectsApi.deleteWorktreesPlan)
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
    worktree_path: "/w/duck-pond/a",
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
    worktree_path: "/w/duck-pond/b",
  },
}

function seed(target: string | null, projects: unknown[], sessions: unknown[]) {
  mockState = {
    deleteProjectTarget: target,
    spine: { projects, sessions, terminals: [] },
  } as unknown as DuxState
}

// What git says the delete does: these dux worktrees go, nothing is kept.
function goes(...removed: string[]) {
  deleteWorktreesPlan.mockResolvedValue({
    removed,
    holding: [],
    holding_others: [],
    persons: [],
    lost_commits: [],
  })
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
  deleteWorktreesPlan.mockReset()
  deleteWorktreesPlan.mockReturnValue(new Promise(() => {}))
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe("DeleteProjectDialog", () => {
  it("opens for an existing project and spells out the cascade (agents + worktrees) once git has answered", async () => {
    goes("/w/duck-pond/a", "/w/duck-pond/b")
    seed("p1", [project1], [sessionA, sessionB])
    render(<DeleteProjectDialog />)
    expect(screen.getByText("Delete project?")).toBeTruthy()
    expect(screen.getByText(/duck-pond/)).toBeTruthy()
    // The two agents and their worktrees must be named so the user knows what
    // the cascade removes; the count of worktrees is the callout's.
    expect(await screen.findByText(/worktrees on disk/)).toBeTruthy()
    expect(screen.getByText(/2 agents/)).toBeTruthy()
    expect(
      screen.getByText(
        (_, el) =>
          el?.tagName === "P" &&
          el.textContent ===
            "This deletes duck-pond, its 2 agents, and their worktrees on disk from dux. This is irreversible. The source checkout is kept.",
      ),
    ).toBeTruthy()
  })

  // The delete shows only the plan git gave: until it has, the dialog says it
  // is asking, claims no worktree goes, and cannot be confirmed.
  it("says it is asking git and holds the confirm until the plan has come", async () => {
    let answer: (plan: DeleteWorktreesPlan) => void = () => {}
    deleteWorktreesPlan.mockReturnValue(new Promise((resolve) => (answer = resolve)))
    seed("p1", [{ ...project1, delete_question: "q2" }], [sessionA, sessionB])
    render(<DeleteProjectDialog />)
    expect(screen.getByText("Asking git which worktrees this delete removes and which commits go with them…")).toBeTruthy()
    const held = screen.getByRole("button", { name: "Delete project" }) as HTMLButtonElement
    expect(held.hasAttribute("disabled") || held.getAttribute("aria-disabled") === "true").toBe(true)
    expect(screen.queryByTestId("delete-project-worktrees")).toBeNull()
    expect(
      screen.getByText(
        (_, el) =>
          el?.tagName === "P" &&
          el.textContent ===
            "This deletes duck-pond and its 2 agents from dux. This is irreversible. The source checkout is kept.",
      ),
    ).toBeTruthy()
    fireEvent.click(held)
    expect(deleteProject).not.toHaveBeenCalled()

    await act(async () => {
      answer({ removed: ["/w/duck-pond/a"], holding: [], holding_others: ["/w/duck-pond/b"], persons: [], lost_commits: [] })
    })
    expect(screen.queryByText(/Asking git/)).toBeNull()
    const go = screen.getByRole("button", { name: "Delete project and 1 worktree" }) as HTMLButtonElement
    expect(go.hasAttribute("disabled")).toBe(false)
    expect(go.getAttribute("aria-disabled")).not.toBe("true")
  })

  it("says the read failed and offers a retry, never guessing a plan and never letting the confirm go", async () => {
    deleteWorktreesPlan.mockRejectedValueOnce(
      new Error("dux's engine could not be reached. Try again."),
    )
    goes("/w/duck-pond/a")
    seed("p1", [project1], [sessionA])
    render(<DeleteProjectDialog />)
    const failed = await screen.findByTestId("delete-project-plan-failed")
    expect(failed.textContent).toBe(
      "Caution: dux could not ask git which worktrees this delete removes and which commits go with them. dux's engine could not be reached. Try again.",
    )
    await vi.waitFor(() =>
      expect(document.activeElement).toBe(screen.getByRole("button", { name: "Cancel" })),
    )
    expect(screen.queryByTestId("delete-project-worktrees")).toBeNull()
    expect(screen.queryByText(/worktree on disk|worktrees on disk/)).toBeNull()
    const held = screen.getByRole("button", { name: "Delete project" }) as HTMLButtonElement
    fireEvent.click(held)
    expect(deleteProject).not.toHaveBeenCalled()

    fireEvent.click(screen.getByRole("button", { name: "Retry" }))
    expect(await screen.findByRole("button", { name: "Delete project and 1 worktree" })).toBeTruthy()
    expect(deleteWorktreesPlan).toHaveBeenCalledTimes(2)
    expect(screen.queryByTestId("delete-project-plan-failed")).toBeNull()
  })

  it("asks git again when the project's agents change while it is open, holding the confirm meanwhile", async () => {
    goes("/w/duck-pond/a")
    seed("p1", [{ ...project1, delete_question: "q1" }], [sessionA])
    const { rerender } = render(<DeleteProjectDialog />)
    expect(await screen.findByRole("button", { name: "Delete project and 1 worktree" })).toBeTruthy()
    expect(deleteWorktreesPlan).toHaveBeenCalledTimes(1)

    let answer: (plan: DeleteWorktreesPlan) => void = () => {}
    deleteWorktreesPlan.mockReturnValue(new Promise((resolve) => (answer = resolve)))
    seed("p1", [{ ...project1, delete_question: "q2" }], [sessionA, sessionB])
    rerender(<DeleteProjectDialog />)
    expect(deleteWorktreesPlan).toHaveBeenCalledTimes(2)
    expect(screen.queryByRole("button", { name: /Delete project and/ })).toBeNull()
    expect(screen.getByText("Asking git which worktrees this delete removes and which commits go with them…")).toBeTruthy()

    await act(async () => {
      answer({ removed: ["/w/duck-pond/a", "/w/duck-pond/b"], holding: [], holding_others: [], persons: [], lost_commits: [] })
    })
    expect(screen.getByRole("button", { name: "Delete project and 2 worktrees" })).toBeTruthy()
  })

  it("asks git again whenever the question dux would ask about the delete changes, and only then", async () => {
    goes("/w/duck-pond/a")
    seed("p1", [{ ...project1, delete_question: "q1" }], [sessionA, sessionB])
    const { rerender } = render(<DeleteProjectDialog />)
    expect(await screen.findByRole("button", { name: "Delete project and 1 worktree" })).toBeTruthy()
    expect(deleteWorktreesPlan).toHaveBeenCalledTimes(1)

    // Another removal in the repository noting the branch it deletes changes
    // the question and nothing else the page holds.
    seed("p1", [{ ...project1, delete_question: "q2" }], [sessionA, sessionB])
    rerender(<DeleteProjectDialog />)
    expect(deleteWorktreesPlan).toHaveBeenCalledTimes(2)
    expect(await screen.findByRole("button", { name: "Delete project and 1 worktree" })).toBeTruthy()

    // A change the question leaves out, such as an agent's program
    // starting, comes with the same question and leaves the answer standing.
    seed("p1", [{ ...project1, delete_question: "q2" }], [{ ...sessionA, status: "active" }, sessionB])
    rerender(<DeleteProjectDialog />)
    expect(deleteWorktreesPlan).toHaveBeenCalledTimes(2)
    expect(screen.getByRole("button", { name: "Delete project and 1 worktree" })).toBeTruthy()

    // An agent's name is part of the question: a rename comes with another
    // question, and git is asked again.
    seed("p1", [{ ...project1, delete_question: "q3" }], [{ ...sessionA, title: "renamed" }, sessionB])
    rerender(<DeleteProjectDialog />)
    expect(deleteWorktreesPlan).toHaveBeenCalledTimes(3)
  })

  it("dispatches the cascade delete on confirm, over who is attached only once they are named", async () => {
    goes("/w/duck-pond/a")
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
    fireEvent.click(await screen.findByRole("button", { name: "Delete project and 1 worktree" }))
    expect(deleteProject).toHaveBeenCalledWith("p1", null)
    const override = await screen.findByRole("button", {
      name: "Delete project and 1 worktree anyway",
    })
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

  // With no agent there is nothing to delete but the project: once git has
  // answered, no empty body pads the card.
  it("shows no body once git has answered that nothing goes, stays or is lost", async () => {
    goes()
    seed("p1", [project1], [])
    render(<DeleteProjectDialog />)
    expect(document.querySelector('[data-slot="modal-body"]')).not.toBeNull()
    await vi.waitFor(() =>
      expect(document.querySelector('[data-slot="modal-body"]')).toBeNull(),
    )
  })

  // Every worktree the cascade removes is asked about on its own: one line per
  // agent with uncommitted files or a failed look, the agent as a chip, in the
  // red callout; quiet while git is asked, and nothing for a clean worktree.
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
    const stuck = {
      ...sessionB,
      id: "s3",
      workspace: { ...sessionB.workspace, worktree_path: "/w/duck-pond/c" },
    }
    goes("/w/duck-pond/a", "/w/duck-pond/b", "/w/duck-pond/c")
    seed(
      "p1",
      [project1],
      [titled(sessionA, "dirty-duck"), titled(sessionB, "clean-duck"), titled(stuck, "stuck-duck")],
    )
    render(<DeleteProjectDialog />)
    const looking = await screen.findByText(
      (_, el) =>
        el?.tagName === "P" &&
        el.textContent === "Looking for uncommitted files in dirty-duck…",
    )
    expect(looking.className).toContain("text-muted-foreground")
    expect(uncommittedFiles.mock.calls.map(([id]) => id)).toEqual(["s1", "s2", "s3"])
    // Counting holds nothing: Delete is live while git is asked.
    expect(
      screen
        .getByRole("button", { name: "Delete project and 3 worktrees" })
        .hasAttribute("disabled"),
    ).toBe(false)

    await act(async () => {
      answers.s1({ uncommitted_files: 3, uncommitted_files_error: null })
      answers.s2({ uncommitted_files: 0, uncommitted_files_error: null })
      answers.s3({ uncommitted_files: null, uncommitted_files_error: "git timed out" })
    })
    const losses = screen.getByTestId("delete-project-losses")
    expect(losses.getAttribute("role")).toBe("note")
    expect([...losses.querySelectorAll("p")].map((p) => p.textContent)).toEqual([
      "3 files in dirty-duck aren't committed and will be deleted.",
      "dux could not look for uncommitted files in stuck-duck (git timed out); check it before deleting it.",
    ])
    expect(losses.textContent?.startsWith("Danger:")).toBe(true)
    expect([...losses.querySelectorAll("code")].map((c) => c.textContent)).toEqual([
      "dirty-duck",
      "stuck-duck",
    ])
    expect(screen.queryByRole("alert")).toBeNull()
  })

  // The commits only an agent's branch holds go with the project: the red
  // callout counts them by agent, and says so when git could not count them,
  // never as none.
  it("counts in its red callout the commits each agent's branch alone holds", async () => {
    deleteWorktreesPlan.mockResolvedValue({
      removed: ["/w/duck-pond/a", "/w/duck-pond/b"],
      holding: [],
      holding_others: [],
      persons: [],
      lost_commits: [
        { session_id: "s1", count: 4, has_remote_refs: true, error: null },
        { session_id: "s2", count: null, has_remote_refs: null, error: "git rev-list failed" },
      ],
    })
    seed("p1", [project1], [
      { ...sessionA, title: "warm-duck" },
      { ...sessionB, title: "lost-duck" },
    ])
    render(<DeleteProjectDialog />)
    const losses = await screen.findByTestId("delete-project-losses")
    expect([...losses.querySelectorAll("p")].map((p) => p.textContent)).toEqual([
      "4 commits in warm-duck are on no branch that stays and on no remote, and will be deleted.",
      "dux could not count the commits in lost-duck that are on no branch that stays (git rev-list failed); check its branches before deleting the project.",
    ])
    expect(losses.textContent?.startsWith("Danger:")).toBe(true)
    expect([...losses.querySelectorAll("code")].map((c) => c.textContent)).toEqual([
      "warm-duck",
      "lost-duck",
    ])
  })

  // The delete never touches the worktree the person made, nor one of dux's
  // that git says another worktree is inside: neither is counted among those
  // that go, neither is asked about uncommitted files, and the yellow callout
  // names each with why it stays.
  it("counts in its callout only the worktrees that go, and names those that stay with why", async () => {
    const persons = {
      id: "x1",
      title: "api-hotfix",
      workspace: {
        kind: "external",
        project_id: "p1",
        branch_name: "hotfix",
        initial_branch: "hotfix",
        source_branch: "main",
        worktree_path: "/home/someone/src/api-hotfix",
        worktree_label: "~/src/api-hotfix",
        repo_status: "working_repo",
        quiet_reason: "",
        no_branch_checked_out: false,
      },
    }
    deleteWorktreesPlan.mockResolvedValue({
      removed: ["/w/duck-pond/a"],
      holding: [],
      holding_others: ["/w/duck-pond/b"],
      persons: ["/home/someone/src/api-hotfix"],
      lost_commits: [],
    })
    seed("p1", [project1], [sessionA, sessionB, persons])
    render(<DeleteProjectDialog />)
    const kept = await screen.findByTestId("delete-project-worktrees")
    expect(kept.textContent?.startsWith("Caution:")).toBe(true)
    expect([...kept.querySelectorAll("p")].map((p) => p.textContent)).toEqual([
      "1 worktree dux made is deleted.",
      "The worktree you made at ~/src/api-hotfix stays as it is.",
      "The worktree at /w/duck-pond/b, which holds another worktree, is kept too.",
    ])
    expect(
      screen.getByText(
        (_, el) =>
          el?.tagName === "P" &&
          el.textContent ===
            "This deletes duck-pond and its 3 agents from dux. This is irreversible. The source checkout is kept.",
      ),
    ).toBeTruthy()
    expect(screen.getByRole("button", { name: "Delete project and 1 worktree" })).toBeTruthy()
    await act(async () => {})
    expect(uncommittedFiles.mock.calls.map(([id]) => id)).not.toContain("x1")
    expect(screen.queryByText(/could not look/)).toBeNull()
    expect(screen.queryByText(/api-hotfix…|in api-hotfix/)).toBeNull()
  })

  // The callout is there whenever a worktree goes, with nothing kept too.
  it("counts the worktrees that go in the yellow callout even when none stays", async () => {
    goes("/w/duck-pond/a", "/w/duck-pond/b")
    seed("p1", [project1], [sessionA, sessionB])
    render(<DeleteProjectDialog />)
    const callout = await screen.findByTestId("delete-project-worktrees")
    expect([...callout.querySelectorAll("p")].map((p) => p.textContent)).toEqual([
      "2 worktrees dux made are deleted.",
    ])
    expect(callout.textContent?.startsWith("Caution:")).toBe(true)
  })

  it("has no worktree callout when none goes and none stays", async () => {
    goes()
    seed("p1", [project1], [])
    render(<DeleteProjectDialog />)
    expect(await screen.findByRole("button", { name: "Delete project" })).toBeTruthy()
    await vi.waitFor(() => expect(screen.queryByText(/Asking git/)).toBeNull())
    expect(screen.queryByTestId("delete-project-worktrees")).toBeNull()
  })

  it("names a project with no worktree to delete plainly on its confirm", async () => {
    goes()
    seed("p1", [project1], [])
    render(<DeleteProjectDialog />)
    await vi.waitFor(() => expect(screen.queryByText(/Asking git/)).toBeNull())
    const confirm = screen.getByRole("button", { name: "Delete project" }) as HTMLButtonElement
    expect(confirm.hasAttribute("disabled")).toBe(false)
    expect(confirm.getAttribute("aria-disabled")).not.toBe("true")
  })

  it("shows a failed uncommitted-files read with dux's sentence and chips once across agents", async () => {
    goes("/w/duck-pond/a", "/w/duck-pond/b")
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
      const found = [...document.querySelectorAll("p")].filter((el) => el.textContent === text)
      expect(found.length).toBeGreaterThan(0)
      return found
    })
    expect(blocks).toHaveLength(1)
    expect([...blocks[0].querySelectorAll("code")].map((c) => c.textContent)).toEqual(["duck-pond"])
  })
})
