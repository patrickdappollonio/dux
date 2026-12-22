// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react"

import type { DuxState } from "@/lib/store"
import { installBrowserHistory } from "@/test/browserHistory"
import { installBootStubs } from "@/test/bootStubs"
import { calloutAround } from "@/test/callout"

// Override `useDux` with a seeded state the mocked setters write back into, and
// spy the store actions the dialog fires; every other store export stays real.
let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    closeRename: vi.fn(),
    submitRename: vi.fn(),
    setRenameDraft: vi.fn(),
    setRenameBranch: vi.fn(),
  }
})

vi.mock("@/lib/sessionsApi", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/sessionsApi")>()
  return {
    ...actual,
    sessionsApi: {
      ...actual.sessionsApi,
      branchPushed: vi.fn(),
      patch: vi.fn(),
    },
  }
})

installBootStubs()
installBrowserHistory()
const { RenameSessionDialog } = await import("./RenameSessionDialog")
const store = await import("@/lib/store")
const api = await import("@/lib/sessionsApi")
const { renamePayload } = await import("@/lib/renameAgent")
const { sanitizeAgentName } = await import("@/lib/agentName")
const submitRename = vi.mocked(store.submitRename)
const setRenameDraft = vi.mocked(store.setRenameDraft)
const setRenameBranch = vi.mocked(store.setRenameBranch)
const branchPushed = vi.mocked(api.sessionsApi.branchPushed)
const patch = vi.mocked(api.sessionsApi.patch)

const managedSession = {
  id: "s1",
  title: null,
  workspace: {
    kind: "managed" as const,
    project_id: "p1",
    branch_name: "feat/login",
    initial_branch: "feat/login",
    branch_provenance: "created" as const,
    source_branch: "main",
    worktree_path: "/tmp/feat-login",
  },
}

const standaloneSession = {
  id: "sa1",
  title: "My Notes",
  workspace: {
    kind: "folder" as const,
    folder_path: "/srv/someone/My Notes",
    folder_label: "/srv/someone/My Notes",
    repo_status: "no_repo" as const,
    quiet_reason: "",
  },
}

function seed(target: string, session: object, draft = "") {
  mockState = {
    renameTarget: target,
    renameDraft: draft,
    renameBranch: false,
    spine: { sessions: [session] },
  } as unknown as DuxState
}

function renderDialog() {
  const view = render(<RenameSessionDialog />)
  const sync = () => view.rerender(<RenameSessionDialog />)
  setRenameDraft.mockImplementation((raw: string) => {
    mockState = { ...mockState, renameDraft: sanitizeAgentName(raw) }
    sync()
  })
  setRenameBranch.mockImplementation((renameBranch: boolean) => {
    mockState = { ...mockState, renameBranch }
    sync()
  })
  return view
}

function saveButton(): HTMLButtonElement {
  return screen.getByRole("button", { name: "Save" }) as HTMLButtonElement
}

function note(): HTMLElement {
  const box = screen.getByRole("checkbox", { name: "Also rename the git branch" })
  return document.getElementById(box.getAttribute("aria-describedby")!)!
}

beforeEach(() => {
  installBootStubs()
  submitRename.mockClear()
  setRenameDraft.mockReset()
  setRenameBranch.mockReset()
  patch.mockReset()
  patch.mockResolvedValue({ accepted: { kind: "made", operation: null }, body: {} })
  branchPushed.mockReset()
  branchPushed.mockResolvedValue({ pushed: false })
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe("RenameSessionDialog", () => {
  it("offers the branch box unticked, with the branch name as the field's hint", () => {
    seed("s1", managedSession)
    renderDialog()
    const box = screen.getByRole("checkbox", { name: "Also rename the git branch" })
    expect(box.getAttribute("aria-checked")).toBe("false")
    expect(screen.getByRole("textbox", { name: "Agent name" }).getAttribute("placeholder"))
      .toBe("feat/login")
    expect(saveButton().disabled).toBe(false)
  })

  it("refuses to save an empty name while the branch box is ticked, and says why", () => {
    seed("s1", managedSession)
    renderDialog()
    fireEvent.click(screen.getByRole("checkbox", { name: "Also rename the git branch" }))
    expect(setRenameBranch).toHaveBeenCalledWith(true)
    expect(saveButton().disabled).toBe(true)
    expect(screen.getByRole("alert").textContent).toBe(
      "Type a name to rename the branch to. An empty name only resets the agent's name.",
    )
    // The refusal is the branch box's own message, field text announced as
    // an alert, and not a callout.
    const line = screen.getByText(/Type a name to rename the branch to/)
    expect(calloutAround(line)).toBeNull()
    expect(line.tagName).toBe("P")
    expect(line.className).toContain("text-destructive")
    fireEvent.keyDown(screen.getByRole("textbox"), { key: "Enter" })
    expect(submitRename).not.toHaveBeenCalled()

    fireEvent.change(screen.getByRole("textbox"), { target: { value: "feat/signin" } })
    expect(saveButton().disabled).toBe(false)
    fireEvent.click(saveButton())
    expect(submitRename).toHaveBeenCalledOnce()
  })

  it("reads the name's rules with its box, and what the branch box does with that box", async () => {
    seed("s1", managedSession)
    renderDialog()
    const read = (el: HTMLElement) =>
      (el.getAttribute("aria-describedby") ?? "").split(" ").map((id) => document.getElementById(id)?.textContent)
    expect(read(screen.getByRole("textbox", { name: "Agent name" }))).toEqual(["Any name git accepts for a branch."])
    await waitFor(() => expect(branchPushed).toHaveBeenCalledWith("s1"))
    expect(read(screen.getByRole("checkbox", { name: "Also rename the git branch" }))).toEqual([note().textContent])
  })

  it("saves an empty name as a reset", () => {
    seed("s1", managedSession)
    renderDialog()
    fireEvent.click(saveButton())
    expect(submitRename).toHaveBeenCalledOnce()
    expect(renamePayload("", false, true)).toEqual({ title: "", rename_branch: false })
    expect(renamePayload(" next ", true, true)).toEqual({ title: "next", rename_branch: true })
  })

  it("holds Save, and Enter, while a rename is on its way", () => {
    seed("s1", managedSession, "feat/signin")
    mockState = { ...mockState, renamePending: true }
    renderDialog()
    // Busy, it keeps its focus, so it says it is unavailable rather than being
    // disabled outright.
    expect(saveButton().getAttribute("aria-disabled")).toBe("true")
    expect(saveButton().getAttribute("aria-busy")).toBe("true")
    fireEvent.keyDown(screen.getByRole("textbox"), { key: "Enter" })
    expect(submitRename).not.toHaveBeenCalled()
  })

  it("sends the branch flag with the title", async () => {
    expect(await store.renameSession("s1", "next", true)).toBe(true)
    expect(patch).toHaveBeenCalledWith("s1", { title: "next", rename_branch: true })
    expect(await store.renameSession("s1", "")).toBe(true)
    expect(patch).toHaveBeenLastCalledWith("s1", { title: "", rename_branch: false })
  })

  it("gives a standalone agent no box and holds its name to the agent-name rules", () => {
    seed("sa1", standaloneSession, "My-Notes")
    renderDialog()
    expect(screen.queryByRole("checkbox")).toBeNull()
    expect(screen.getByText(/show its folder's name again/)).toBeTruthy()
    const field = screen.getByRole("textbox", { name: "Agent name" })
    expect(field.getAttribute("placeholder")).toBe("My-Notes")
    fireEvent.change(field, { target: { value: "My Notes: 2026" } })
    expect((field as HTMLInputElement).value).toBe("My-Notes-2026")
    fireEvent.change(field, { target: { value: "notes/" } })
    expect(saveButton().disabled).toBe(true)
    fireEvent.change(field, { target: { value: "notes" } })
    fireEvent.click(saveButton())
    expect(submitRename).toHaveBeenCalledOnce()
    expect(renamePayload("notes", true, false)).toEqual({
      title: "notes",
      rename_branch: false,
    })
    expect(branchPushed).not.toHaveBeenCalled()
  })

  it("says only what the box does when nothing is pushed", async () => {
    seed("s1", managedSession)
    renderDialog()
    await waitFor(() => expect(branchPushed).toHaveBeenCalledWith("s1"))
    expect(note().textContent).toBe("Renames feat/login to the new name.")
    expect([...note().querySelectorAll("code")].map((c) => c.textContent)).toEqual([
      "feat/login",
    ])
  })

  it("warns that the pull request the server names and the pushed branch keep the old name", async () => {
    branchPushed.mockResolvedValue({ pushed: true })
    const pr = { number: 42, state: "draft", title: "Login", url: "u", overridden: false }
    seed("s1", { ...managedSession, pr, prs: [pr], rename_warning_pr: 42 })
    renderDialog()
    await waitFor(() =>
      expect(note().textContent).toBe(
        "Renames feat/login on this machine only: pull request #42 and the pushed branch stay on the old name.",
      ),
    )
    expect(note().className).toContain("text-dux-warning")
  })

  it("warns about a pushed branch with no pull request", async () => {
    branchPushed.mockResolvedValue({ pushed: true })
    // An open one the server does not name (its repository unknown) is no
    // warning.
    const pr = { number: 7, state: "open", title: "Old", url: "u", overridden: false }
    seed("s1", { ...managedSession, pr, prs: [pr] })
    renderDialog()
    await waitFor(() =>
      expect(note().textContent).toBe(
        "Renames feat/login on this machine only: the pushed branch on the remote keeps the old name.",
      ),
    )
  })
})
