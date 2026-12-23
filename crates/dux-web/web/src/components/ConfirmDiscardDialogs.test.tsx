// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"

import type { DuxState } from "@/lib/store"
import type { ChangedFileView } from "@/lib/types"

// A folded folder is one row standing for thousands of files. Both discard
// dialogs must say so, in the same words the terminal UI uses: calling a
// 30,000-file folder "1 file" understates exactly what a destructive act is
// about to take, and a repository of its own takes its history with it.

let mockState: DuxState
const closeDiscard = vi.hoisted(() => vi.fn())
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return { ...actual, useDux: () => mockState, closeDiscard }
})

// The server answers how many files actually went: five here, whatever the
// dialog said, so a toast that reports it shows the server's number.
const discard = vi.hoisted(() => vi.fn(() => Promise.resolve(5)))
vi.mock("@/lib/git", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/git")>()
  return { ...actual, git: { ...actual.git, discard } }
})

const notifySuccess = vi.hoisted(() => vi.fn())
const notifyWarning = vi.hoisted(() => vi.fn())
const notifyError = vi.hoisted(() => vi.fn())
vi.mock("@/lib/notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/notify")>()
  return { ...actual, notifySuccess, notifyWarning, notifyError }
})

import { GitRequestError } from "@/lib/git"
import { chip, proseText, type Prose } from "@/lib/prose"
import { expansionsFor, resetExpansionsForTests, toggleFolder } from "@/lib/changesExpansion"
import { folderKey } from "@/lib/changesTree"
import { installBootStubsAndMatchMedia } from "@/test/bootStubs"
import { calloutAround, calloutsIn } from "@/test/callout"
import { duxAnswer, goneAnswer } from "@/test/duxAnswer"
import { stubRoutedFetch } from "@/test/routedFetch"

installBootStubsAndMatchMedia()
const realGit = await vi.importActual<typeof import("@/lib/git")>("@/lib/git")
const { ConfirmDiscardFileDialog } = await import("./ConfirmDiscardFileDialog")
const { ConfirmDiscardFilesDialog } = await import("./ConfirmDiscardFilesDialog")

afterEach(() => {
  cleanup()
  resetExpansionsForTests()
  installBootStubsAndMatchMedia()
  vi.clearAllMocks()
})

const folder: ChangedFileView = {
  path: "node_modules",
  status: "??",
  additions: 0,
  deletions: 0,
  binary: false,
  diff_excluded: false,
  kind: "directory",
  file_count: 28747,
  nested_repositories: 1,
  linked_worktrees: 1,
}
const nested: ChangedFileView = {
  path: "vendor/lib",
  status: "??",
  additions: 0,
  deletions: 0,
  binary: false,
  diff_excluded: false,
  kind: "nested_repository",
}
const plain: ChangedFileView = {
  path: "notes.md",
  status: "??",
  additions: 1,
  deletions: 0,
  binary: false,
  diff_excluded: false,
}

function stateOn(path: string, unstaged: ChangedFileView[]): DuxState {
  const row = [folder, nested, plain].find((f) => f.path === path)!
  return {
    discardTarget: { sessionId: "s1", path, untracked: true, row },
    changes: {
      sessionId: "s1",
      phase: "loaded",
      rev: 1,
      staged: [],
      unstaged,
      error: null,
    },
  } as unknown as DuxState
}

function openOn(path: string) {
  mockState = stateOn(path, [folder, nested, plain])
  return render(<ConfirmDiscardFileDialog />)
}

// True when each piece is in the text, one after the other.
function sentencesInOrder(text: string, pieces: string[]): boolean {
  let from = 0
  for (const piece of pieces) {
    const at = text.indexOf(piece, from)
    if (at === -1) return false
    from = at + piece.length
  }
  return true
}

function dialogText(): string {
  return (screen.getByRole("dialog").textContent ?? "").replace(/\s+/g, " ")
}

describe("the single discard dialog", () => {
  it("names a folder with its trailing slash, its file count and what it keeps", () => {
    openOn("node_modules")
    const text = dialogText()
    expect(text).toContain("node_modules/")
    expect(text).toContain("28,747 files")
    expect(text).toContain("Files the repository ignores inside it are kept")
    expect(text).toContain("The 1 nested repository inside it is kept")
    expect(text).toContain("The 1 worktree of this repository inside it is kept")
    expect(screen.getByRole("button", { name: "Delete" })).toBeTruthy()
    // The folder is a chip, never a quotation.
    expect(
      screen.getAllByText("node_modules/").some((el) => el.closest("code") !== null),
    ).toBe(true)
  })

  // One red callout holds the sentences in the order the terminal UI's confirm
  // has them: what is lost, what is kept, then that it cannot be undone. It is
  // there when the dialog opens, so a note and not an alert.
  it("says what is lost, what is kept and that it cannot be undone, in that order, in one danger callout", () => {
    openOn("node_modules")
    const read = calloutAround(screen.getByText(/will be permanently DELETED from disk/))
    expect(read?.tone).toBe("danger")
    expect(read?.role).toBe("note")
    const text = read?.element.textContent ?? ""
    expect(sentencesInOrder(text, [
      "28,747 files",
      "will be permanently DELETED from disk.",
      "Files the repository ignores inside it are kept.",
      "nested repository inside it is kept.",
      "worktree of this repository inside it is kept.",
      "This action cannot be undone.",
    ])).toBe(true)
    expect(text.trimEnd().endsWith("This action cannot be undone.")).toBe(true)
  })

  it("says an untracked file's loss and a repository's in a danger callout", () => {
    for (const path of ["notes.md", "vendor/lib"]) {
      openOn(path)
      expect(calloutAround(screen.getByText(/cannot be undone/))?.tone).toBe("danger")
      cleanup()
    }
  })

  it("warns that a repository of its own goes with its history", () => {
    openOn("vendor/lib")
    expect(dialogText()).toContain(
      "including its history and any commits not pushed anywhere else",
    )
  })

  // A destructive act is always confirmed once it lands, in words that say
  // what went: here, a whole folder's files.
  it("confirms the delete with a toast once the server answers", async () => {
    openOn("node_modules")
    screen.getByRole("button", { name: "Delete" }).click()
    await vi.waitFor(() => expect(notifySuccess).toHaveBeenCalledTimes(1))
    // The toast says how many files actually went, not the dialog's count.
    expect(proseText(notifySuccess.mock.calls[0]![0])).toContain(
      "Deleted the untracked files in node_modules/ (5 files)",
    )
    // What the user confirmed travels with the request, its file count
    // included, so the server can refuse a folder that became something else
    // or grew meanwhile.
    expect(discard).toHaveBeenCalledWith("s1", "node_modules", {
      kind: "directory",
      files: 28747,
    })
  })

  // A discard that was made asks the pane to catch up, so the file does not
  // sit there until something else refreshes the list.
  it("refreshes the pane after a single-file discard is made", async () => {
    const fetchMock = vi.fn(async (input: unknown) => {
      const url = String(input)
      if (url.startsWith("/api/v1/sessions/s1/git/refresh-changes")) {
        return new Response("", { status: 200 })
      }
      if (url.startsWith("/api/v1/sessions/s1/changes")) {
        return new Response(JSON.stringify({ rev: 2, staged: [], unstaged: [] }), {
          status: 200,
          headers: { "content-type": "application/json" },
        })
      }
      throw new Error(`unexpected fetch: ${url}`)
    })
    vi.stubGlobal("fetch", fetchMock)
    const { selectSession } = await import("@/lib/store")
    selectSession("s1")

    openOn("notes.md")
    screen.getByRole("button", { name: "Discard" }).click()
    await vi.waitFor(() => expect(notifySuccess).toHaveBeenCalledTimes(1))
    await vi.waitFor(() =>
      expect(
        fetchMock.mock.calls.some(([url]) =>
          String(url).startsWith("/api/v1/sessions/s1/git/refresh-changes"),
        ),
      ).toBe(true),
    )
  })

  // The dialog says what it opened on, and that is what a click confirms: a
  // folder that becomes a repository while the dialog is open closes it and
  // says so, rather than quietly turning into the history warning one click
  // away from deleting that history.
  it("closes and says so when the folder changes kind while it is open", () => {
    const { rerender } = openOn("node_modules")
    expect(dialogText()).toContain("28,747 files")

    mockState = stateOn("node_modules", [
      { ...folder, kind: "nested_repository" },
      nested,
      plain,
    ])
    rerender(<ConfirmDiscardFileDialog />)

    expect(screen.queryByRole("dialog")).toBeNull()
    expect(closeDiscard).toHaveBeenCalled()
    expect(discard).not.toHaveBeenCalled()
    expect(notifyWarning).toHaveBeenCalledTimes(1)
    expect(proseText(notifyWarning.mock.calls[0]![0])).toBe(
      "node_modules/ changed while the dialog was open: it is now a repository of its own, " +
        "with a history. Nothing was deleted; look at it again before deleting it.",
    )
  })

  it("closes and says so when the folder grows while it is open", () => {
    const { rerender } = openOn("node_modules")
    mockState = stateOn("node_modules", [
      { ...folder, file_count: 30003 },
      nested,
      plain,
    ])
    rerender(<ConfirmDiscardFileDialog />)

    expect(screen.queryByRole("dialog")).toBeNull()
    expect(closeDiscard).toHaveBeenCalled()
    expect(discard).not.toHaveBeenCalled()
    expect(proseText(notifyWarning.mock.calls[0]![0])).toBe(
      "node_modules/ changed while the dialog was open: it now holds 30,003 files. " +
        "Nothing was deleted; look at it again before deleting it.",
    )
  })

  it("keeps the file wording for a file", () => {
    openOn("notes.md")
    expect(dialogText()).toContain("is untracked and will be permanently DELETED")
    expect(screen.getByRole("button", { name: "Discard" })).toBeTruthy()
  })

  it("waits for dux's answer and stays open with its sentence when the delete is refused", async () => {
    let refuse: (e: Error) => void = () => {}
    discard.mockReturnValueOnce(new Promise<number>((_, reject) => (refuse = reject)))
    openOn("node_modules")
    const button = screen.getByRole("button", { name: "Delete" })
    fireEvent.click(button)
    await vi.waitFor(() => expect(button.getAttribute("aria-busy")).toBe("true"))
    fireEvent.click(button)
    expect(discard).toHaveBeenCalledTimes(1)

    const said = "Firefox on Linux is driving this agent right now."
    refuse(
      new GitRequestError(said, 423, {
        reason: "driven",
        subject: null,
        stopped: null,
        said,
        unsure: false,
      }),
    )
    expect(await screen.findByText("Firefox on Linux is driving this agent right now.")).toBeTruthy()
    expect(closeDiscard).not.toHaveBeenCalled()
    expect(notifySuccess).not.toHaveBeenCalled()

    fireEvent.click(button)
    await vi.waitFor(() => expect(closeDiscard).toHaveBeenCalled())
    expect(notifySuccess).toHaveBeenCalledTimes(1)
  })

  it("closes when dux answers that the agent no longer exists", async () => {
    discard.mockImplementationOnce(realGit.git.discard)
    const fetchMock = vi.fn(async (input: unknown) => {
      if (!String(input).startsWith("/api/v1/sessions/s1/git/discard")) {
        throw new Error("offline test")
      }
      return goneAnswer("session")
    })
    vi.stubGlobal("fetch", fetchMock)
    openOn("notes.md")
    fireEvent.click(screen.getByRole("button", { name: "Discard" }))
    await vi.waitFor(() => expect(closeDiscard).toHaveBeenCalled(), { timeout: 3000 })
    expect(fetchMock).toHaveBeenCalled()
    expect(notifySuccess).not.toHaveBeenCalled()
  })

  // A file row is confirmed as a file, so the server refuses it once a
  // folder has taken the name rather than cleaning that folder.
  it("tells the server a file row is a file", async () => {
    openOn("notes.md")
    screen.getByRole("button", { name: "Discard" }).click()
    await vi.waitFor(() => expect(discard).toHaveBeenCalledTimes(1))
    expect(discard).toHaveBeenCalledWith("s1", "notes.md", { kind: "file" })
  })

  it("keeps the confirmation open for a file inside an opened git folder", async () => {
    const insideFile: ChangedFileView = {
      path: "node_modules/pkg/index.js",
      status: "??",
      additions: 4,
      deletions: 0,
      binary: false,
      diff_excluded: false,
    }
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: unknown) => {
        if (String(input).includes("/changes/children")) {
          return {
            ok: true,
            status: 200,
            json: async () => ({
              dir: "node_modules",
              side: "unstaged",
              children: [insideFile],
            }),
            text: async () => "",
            headers: { get: () => "application/json" },
          } as unknown as Response
        }
        throw new Error(`unexpected fetch: ${String(input)}`)
      }),
    )
    toggleFolder("s1", "unstaged", folder)
    await vi.waitFor(() => {
      expect(expansionsFor("s1").get(folderKey("unstaged", "node_modules"))?.children).toEqual([
        insideFile,
      ])
    })
    mockState = {
      discardTarget: {
        sessionId: "s1",
        path: insideFile.path,
        untracked: true,
        row: insideFile,
      },
      changes: {
        sessionId: "s1",
        phase: "loaded",
        rev: 1,
        staged: [],
        unstaged: [folder],
        error: null,
      },
    } as unknown as DuxState
    render(<ConfirmDiscardFileDialog />)
    expect(screen.getByRole("dialog")).toBeTruthy()
    expect(dialogText()).toContain("node_modules/pkg/index.js")
    expect(closeDiscard).not.toHaveBeenCalled()
  })

  it("keeps the dialog open on 423 driven (nested driven folder), warns with try-again on 409 in-the-way, and refreshes on 409 changed/file", async () => {
    // 1) 423 driven (plain sentence): wait while busy, then stay open with dux's sentence, no toast.
    let releaseDriven: (resp: Response) => void = () => {}
    discard.mockImplementationOnce(realGit.git.discard)
    const otherFetch = vi.fn(async (input: unknown) => {
      const url = String(input)
      if (url.startsWith("/api/v1/sessions/s1/git/refresh-changes")) {
        return new Response("", { status: 200 })
      }
      if (url.startsWith("/api/v1/sessions/s1/changes")) {
        return new Response(JSON.stringify({ rev: 2, staged: [], unstaged: [] }), {
          status: 200,
          headers: { "content-type": "application/json" },
        })
      }
      throw new Error(`unexpected fetch: ${url}`)
    })
    const fetchMock = stubRoutedFetch(
      (url) => url.startsWith("/api/v1/sessions/s1/git/discard"),
      otherFetch,
    )
    fetchMock.mockImplementationOnce(
      () =>
        new Promise<Response>((resolve) => {
          releaseDriven = resolve
        }),
    )

    openOn("node_modules")
    const deleteBtn = screen.getByRole("button", { name: "Delete" })
    fireEvent.click(deleteBtn)
    await vi.waitFor(() => expect(deleteBtn.getAttribute("aria-busy")).toBe("true"))

    const drivenSentence =
      "Cannot delete this folder because Firefox on Linux is driving the standalone agent inside it."
    releaseDriven(
      new Response(drivenSentence, {
        status: 423,
        headers: { "content-type": "text/plain", "x-dux-reason": "driven" },
      }),
    )
    expect(await screen.findByText(drivenSentence)).toBeTruthy()
    expect(closeDiscard).not.toHaveBeenCalled()
    expect(notifySuccess).not.toHaveBeenCalled()
    expect(notifyWarning).not.toHaveBeenCalled()
    expect(notifyError).not.toHaveBeenCalled()
    expect(mockState.changes.unstaged.some((f) => f.path === "node_modules")).toBe(true)

    // 2) 409 in-the-way with Retry-After -> stays open with warning "Try again in a moment" and chips.
    const lockProse: Prose = [
      "Could not discard the file's changes. Git's lock ",
      chip(".git/index.lock"),
      " is held by another git process. Try again in a moment.",
    ]
    discard.mockImplementationOnce(realGit.git.discard)
    fetchMock.mockResolvedValueOnce(
      duxAnswer(409, { "x-dux-reason": "in-the-way", "retry-after": "2" }, lockProse),
    )
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    expect(await screen.findByText("Try again in a moment")).toBeTruthy()
    expect(
      screen.getAllByText(".git/index.lock").some((el) => el.closest("code") !== null),
    ).toBe(true)
    expect(closeDiscard).not.toHaveBeenCalled()
    expect(notifyError).not.toHaveBeenCalled()

    // 3) 422 refused with chips -> stays open with dux's sentence and chips.
    const refusedProse: Prose = [
      "Cannot delete ",
      chip("node_modules/"),
      " because it now holds more files than you confirmed.",
    ]
    discard.mockImplementationOnce(realGit.git.discard)
    fetchMock.mockResolvedValueOnce(duxAnswer(422, { "x-dux-reason": "refused" }, refusedProse))
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    expect(await screen.findByText(/holds more files than you confirmed/)).toBeTruthy()
    expect(closeDiscard).not.toHaveBeenCalled()

    // 3b) 400 invalid (field: path) and 500 failed -> each stays open with dux's sentence.
    const badPath: Prose = ["Cannot discard ", chip("../escape"), " because it is not a plain path."]
    discard.mockImplementationOnce(realGit.git.discard)
    fetchMock.mockResolvedValueOnce(
      duxAnswer(400, { "x-dux-reason": "invalid", "x-dux-field": "path" }, badPath),
    )
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    expect(await screen.findByText(/is not a plain path/)).toBeTruthy()
    expect(screen.getAllByText("../escape").some((el) => el.closest("code") !== null)).toBe(true)
    expect(closeDiscard).not.toHaveBeenCalled()

    const gitFailed = "Could not discard the file's changes. git checkout failed. Fix the error and try again."
    discard.mockImplementationOnce(realGit.git.discard)
    fetchMock.mockResolvedValueOnce(
      new Response(JSON.stringify({ error: "failed", message: gitFailed }), {
        status: 500,
        headers: { "content-type": "application/json", "x-dux-reason": "failed" },
      }),
    )
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    expect(await screen.findByText(gitFailed)).toBeTruthy()
    expect(closeDiscard).not.toHaveBeenCalled()

    // 4) 409 changed/file -> closes dialog, notifies once with chip, and triggers pane refresh.
    const { selectSession } = await import("@/lib/store")
    selectSession("s1")
    const notChanged: Prose = [
      "File ",
      chip("node_modules"),
      " is not changed in this working copy any more. Refresh the changes and try again.",
    ]
    discard.mockImplementationOnce(realGit.git.discard)
    fetchMock.mockResolvedValueOnce(
      duxAnswer(409, { "x-dux-reason": "changed", "x-dux-subject": "file" }, notChanged),
    )
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    await vi.waitFor(() => expect(closeDiscard).toHaveBeenCalledTimes(1))
    expect(notifySuccess).toHaveBeenCalledWith(notChanged)
    expect(notifyWarning).not.toHaveBeenCalled()
    await vi.waitFor(() =>
      expect(
        otherFetch.mock.calls.some(([url]) =>
          String(url).startsWith("/api/v1/sessions/s1/git/refresh-changes"),
        ),
      ).toBe(true),
    )
  })

  it("warns in the dialog and reconciles the pane when no answer comes for a single-file discard", async () => {
    let rejectDiscard: (e: unknown) => void = () => {}
    discard.mockImplementationOnce(realGit.git.discard)
    const fetchMock = vi.fn(async (input: unknown) => {
      const url = String(input)
      if (url.startsWith("/api/v1/sessions/s1/git/discard")) {
        return new Promise<Response>((_, reject) => {
          rejectDiscard = reject
        })
      }
      if (url.startsWith("/api/v1/sessions/s1/git/refresh-changes")) {
        return new Response("", { status: 200 })
      }
      if (url.startsWith("/api/v1/sessions/s1/changes")) {
        return new Response(JSON.stringify({ rev: 2, staged: [], unstaged: [] }), {
          status: 200,
          headers: { "content-type": "application/json" },
        })
      }
      throw new Error(`unexpected fetch: ${url}`)
    })
    vi.stubGlobal("fetch", fetchMock)
    const { selectSession } = await import("@/lib/store")
    selectSession("s1")

    openOn("notes.md")
    const button = screen.getByRole("button", { name: "Discard" })
    fireEvent.click(button)
    await vi.waitFor(() => expect(button.getAttribute("aria-busy")).toBe("true"))

    rejectDiscard(new TypeError("Failed to fetch"))
    const alert = await screen.findByRole("alert")
    expect(alert.textContent).toBe(
      "dux did not answer, so it is not known whether it could discard the changes. Look before trying again.",
    )
    expect(alert.className).toContain("border-dux-warning")
    expect(alert.className).not.toContain("border-destructive")
    expect(screen.queryByText("Try again in a moment")).toBeNull()
    expect(closeDiscard).not.toHaveBeenCalled()
    await vi.waitFor(() =>
      expect(
        fetchMock.mock.calls.some(([url]) =>
          String(url).startsWith("/api/v1/sessions/s1/git/refresh-changes"),
        ),
      ).toBe(true),
    )
  })
})

describe("bare repositories inside a folder", () => {
  const withBare: ChangedFileView = {
    path: "vendor",
    status: "??",
    additions: 0,
    deletions: 0,
    binary: false,
    diff_excluded: false,
    kind: "directory",
    file_count: 43,
    bare_repositories: ["vendor/fixture.git"],
    files_in_bare_repositories: 40,
  }

  // To git a bare repository is files, so the row counts them; a folder
  // delete keeps it, so the dialog names it and counts only what goes.
  it("names the bare repository the single delete keeps", () => {
    mockState = {
      discardTarget: { sessionId: "s1", path: "vendor", untracked: true, row: withBare },
      changes: {
        sessionId: "s1",
        phase: "loaded",
        rev: 1,
        staged: [],
        unstaged: [withBare],
        error: null,
      },
    } as unknown as DuxState
    render(<ConfirmDiscardFileDialog />)
    const text = dialogText()
    expect(text).toContain("The 3 files inside vendor/ will be permanently DELETED")
    expect(text).toContain(
      "The bare repository vendor/fixture.git/ inside it is kept, with the 40 files it holds.",
    )
    expect(
      screen.getAllByText("vendor/fixture.git/").some((el) => el.closest("code") !== null),
    ).toBe(true)
  })

  it("counts only what the bulk delete removes and names what it keeps", () => {
    render(
      <ConfirmDiscardFilesDialog
        open
        paths={["vendor", "notes.md"]}
        unstaged={[withBare, plain]}
        onCancel={() => {}}
        onConfirm={() => {}}
      />,
    )
    const text = dialogText()
    expect(text).toContain("4 untracked files will be permanently DELETED")
    expect(text).toContain(
      "The bare repository vendor/fixture.git/ inside them is kept, with the 40 files it holds.",
    )
  })
})

describe("the bulk discard dialog", () => {
  function openBulk(paths: string[]) {
    render(
      <ConfirmDiscardFilesDialog
        open
        paths={paths}
        unstaged={[folder, nested, plain]}
        onCancel={() => {}}
        onConfirm={() => {}}
      />,
    )
  }

  // Rows a delete would not act on are left out of the count and the
  // request, and the dialog says which and why rather than letting the
  // server refuse them afterwards.
  it("leaves out the rows it would not delete, and says why", () => {
    const onConfirm = vi.fn()
    const linked: ChangedFileView = {
      path: "inner-wt",
      status: "??",
      additions: 0,
      deletions: 0,
      binary: false,
      diff_excluded: false,
      kind: "linked_worktree",
    }
    const nestedOnly: ChangedFileView = {
      path: "vendor-only",
      status: "??",
      additions: 0,
      deletions: 0,
      binary: false,
      diff_excluded: false,
      kind: "directory",
      file_count: 0,
      nested_repositories: 1,
    }
    render(
      <ConfirmDiscardFilesDialog
        open
        paths={["node_modules", "inner-wt", "vendor-only"]}
        unstaged={[folder, linked, nestedOnly]}
        onCancel={() => {}}
        onConfirm={onConfirm}
      />,
    )
    const text = dialogText()
    expect(text).toContain("28,747 untracked files will be permanently DELETED")
    expect(text).toContain("2 selected rows are left out")
    expect(text).toContain("inner-wt/ is a worktree of this repository")
    expect(text).toContain("vendor-only/ holds only repositories of their own")
    // Each left-out folder is a chip, not a path in a plain sentence.
    for (const name of ["inner-wt/", "vendor-only/"]) {
      expect(
        screen.getAllByText(name).some((el) => el.closest("code") !== null),
        name,
      ).toBe(true)
    }
    screen.getByRole("button", { name: "Discard" }).click()
    // What each folder was when the dialog opened travels with it.
    expect(onConfirm).toHaveBeenCalledWith(["node_modules"], {
      node_modules: { kind: "directory", files: 28747 },
    })
  })

  it("closes and says so when a selected folder changes kind while it is open", () => {
    const onCancel = vi.fn()
    const onConfirm = vi.fn()
    const dialog = (unstaged: ChangedFileView[]) => (
      <ConfirmDiscardFilesDialog
        open
        paths={["node_modules", "notes.md"]}
        unstaged={unstaged}
        onCancel={onCancel}
        onConfirm={onConfirm}
      />
    )
    const { rerender } = render(dialog([folder, plain]))
    expect(dialogText()).toContain("28,748 untracked files")

    rerender(dialog([{ ...folder, kind: "nested_repository" }, plain]))

    expect(screen.queryByRole("dialog")).toBeNull()
    expect(onCancel).toHaveBeenCalled()
    expect(onConfirm).not.toHaveBeenCalled()
    expect(proseText(notifyWarning.mock.calls[0]![0])).toContain(
      "node_modules/ changed while the dialog was open: it is now a repository of its own",
    )
  })

  it("closes and says so when a selected folder grows while it is open", () => {
    const onCancel = vi.fn()
    const dialog = (unstaged: ChangedFileView[]) => (
      <ConfirmDiscardFilesDialog
        open
        paths={["node_modules"]}
        unstaged={unstaged}
        onCancel={onCancel}
        onConfirm={() => {}}
      />
    )
    const { rerender } = render(dialog([folder]))
    rerender(dialog([{ ...folder, file_count: 30003 }]))

    expect(screen.queryByRole("dialog")).toBeNull()
    expect(onCancel).toHaveBeenCalled()
    expect(proseText(notifyWarning.mock.calls[0]![0])).toContain("it now holds 30,003 files")
  })

  // The copy is what the rows were when the dialog opened, not whatever the
  // live list says a moment later.
  it("words the dialog from the rows it opened on", () => {
    const dialog = (unstaged: ChangedFileView[]) => (
      <ConfirmDiscardFilesDialog
        open
        paths={["node_modules"]}
        unstaged={unstaged}
        onCancel={() => {}}
        onConfirm={() => {}}
      />
    )
    const { rerender } = render(dialog([folder]))
    // Fewer files is still the folder the user meant: the dialog stays, and
    // the server reports what actually went.
    rerender(dialog([{ ...folder, file_count: 5 }]))
    expect(dialogText()).toContain("28,747 files inside node_modules/")
  })

  it("counts the files inside a folder rather than one for it", () => {
    openBulk(["node_modules", "notes.md"])
    const text = dialogText()
    expect(text).toContain("28,748 untracked files will be permanently DELETED")
    expect(text).toContain("Files the repository ignores inside the folders are kept")
    expect(text).toContain("The 1 nested repository inside them is kept")
    expect(text).not.toContain("2 untracked files")
  })

  it("says what is lost, what is kept and that it cannot be undone, in that order, in one danger callout", () => {
    openBulk(["node_modules", "notes.md"])
    const read = calloutAround(screen.getByText(/will be permanently DELETED from disk/))
    expect(read?.tone).toBe("danger")
    expect(read?.role).toBe("note")
    const text = read?.element.textContent ?? ""
    expect(sentencesInOrder(text, [
      "28,748 untracked files",
      "will be permanently DELETED from disk.",
      "Files the repository ignores inside the folders are kept.",
      "nested repository inside them is kept.",
      "This action cannot be undone.",
    ])).toBe(true)
    expect(text.trimEnd().endsWith("This action cannot be undone.")).toBe(true)
  })

  it("puts the rows it leaves out between what is kept and that it cannot be undone", () => {
    const linked: ChangedFileView = { ...plain, path: "inner-wt", kind: "linked_worktree" }
    render(
      <ConfirmDiscardFilesDialog
        open
        paths={["node_modules", "inner-wt"]}
        unstaged={[folder, linked]}
        onCancel={() => {}}
        onConfirm={() => {}}
      />,
    )
    const read = calloutAround(screen.getByText(/will be permanently DELETED/))
    expect(read?.tone).toBe("danger")
    expect(sentencesInOrder(read?.element.textContent ?? "", [
      "will be permanently DELETED from disk.",
      "inside them is kept.",
      "1 selected row is left out",
      "This action cannot be undone.",
    ])).toBe(true)
  })

  // Nothing can be discarded, so nothing is lost: there is no red callout and
  // no "cannot be undone"; the dialog's statement is that every row is left
  // out and why, as a caution.
  it("states that every row is left out, and why, as a caution and not as a danger", () => {
    const linked: ChangedFileView = { ...plain, path: "inner-wt", kind: "linked_worktree" }
    render(
      <ConfirmDiscardFilesDialog
        open
        paths={["inner-wt"]}
        unstaged={[linked]}
        onCancel={() => {}}
        onConfirm={() => {}}
      />,
    )
    const read = calloutAround(screen.getByText(/is left out/))
    expect(read?.tone).toBe("warning")
    expect(read?.element.textContent).toContain("inner-wt/ is a worktree of this repository")
    expect(calloutsIn(screen.getByRole("dialog")).map((c) => c.tone)).toEqual(["warning"])
    expect(dialogText()).not.toContain("cannot be undone")
  })

  it("says a plain folder's delete in a danger callout", () => {
    render(
      <ConfirmDiscardFilesDialog
        open
        plainFolder
        paths={["notes.md"]}
        unstaged={[plain]}
        onCancel={() => {}}
        onConfirm={() => {}}
      />,
    )
    expect(calloutAround(screen.getByText(/cannot be undone/))?.tone).toBe("danger")
  })

  it("warns about the history of a repository of its own", () => {
    openBulk(["vendor/lib"])
    expect(dialogText()).toContain(
      "including its history and any commits not pushed anywhere else",
    )
  })

  it("asks about a single ticked git entry by name, matching the single-row dialog", () => {
    const tracked: ChangedFileView = {
      path: "src/app.ts",
      status: " M",
      additions: 3,
      deletions: 1,
      binary: false,
      diff_excluded: false,
    }
    const { rerender } = render(
      <ConfirmDiscardFilesDialog
        open
        sessionId="s1"
        paths={["src/app.ts"]}
        unstaged={[tracked, plain, folder, nested]}
        onCancel={() => {}}
        onConfirm={() => {}}
      />,
    )
    let text = dialogText()
    expect(text).toContain("Discard changes to src/app.ts?")
    expect(text).toContain(
      "All changes to src/app.ts will be restored to its last committed state. This action cannot be undone.",
    )
    expect(
      screen.getAllByText("src/app.ts").some((el) => el.closest("code") !== null),
    ).toBe(true)
    expect(screen.getByRole("button", { name: "Discard" })).toBeTruthy()

    // Close and reopen on a single untracked file.
    rerender(
      <ConfirmDiscardFilesDialog
        open={false}
        sessionId="s1"
        paths={[]}
        unstaged={[tracked, plain, folder, nested]}
        onCancel={() => {}}
        onConfirm={() => {}}
      />,
    )
    rerender(
      <ConfirmDiscardFilesDialog
        open
        sessionId="s1"
        paths={["notes.md"]}
        unstaged={[tracked, plain, folder, nested]}
        onCancel={() => {}}
        onConfirm={() => {}}
      />,
    )
    text = dialogText()
    expect(text).toContain("Discard changes to notes.md?")
    expect(text).toContain(
      "notes.md is untracked and will be permanently DELETED from disk. This action cannot be undone.",
    )
    expect(screen.getByRole("button", { name: "Discard" })).toBeTruthy()

    // Close and reopen on a single untracked directory.
    rerender(
      <ConfirmDiscardFilesDialog
        open={false}
        sessionId="s1"
        paths={[]}
        unstaged={[tracked, plain, folder, nested]}
        onCancel={() => {}}
        onConfirm={() => {}}
      />,
    )
    rerender(
      <ConfirmDiscardFilesDialog
        open
        sessionId="s1"
        paths={["node_modules"]}
        unstaged={[tracked, plain, folder, nested]}
        onCancel={() => {}}
        onConfirm={() => {}}
      />,
    )
    text = dialogText()
    expect(text).toContain("Delete the untracked folder node_modules/?")
    expect(text).toContain(
      "The 28,747 files inside node_modules/ will be permanently DELETED from disk.",
    )
    expect(screen.getByRole("button", { name: "Delete" })).toBeTruthy()

    // Close and reopen on a single nested repository.
    rerender(
      <ConfirmDiscardFilesDialog
        open={false}
        sessionId="s1"
        paths={[]}
        unstaged={[tracked, plain, folder, nested]}
        onCancel={() => {}}
        onConfirm={() => {}}
      />,
    )
    rerender(
      <ConfirmDiscardFilesDialog
        open
        sessionId="s1"
        paths={["vendor/lib"]}
        unstaged={[tracked, plain, folder, nested]}
        onCancel={() => {}}
        onConfirm={() => {}}
      />,
    )
    expect(dialogText()).toContain("Delete vendor/lib/?")
    expect(dialogText()).toContain("vendor/lib/ is a repository of its own.")
    expect(screen.getByRole("button", { name: "Delete" })).toBeTruthy()
  })

  it("stays open while waiting for dux, shows refusals with chips inside the dialog, and closes only when the discard went", async () => {
    let settle: (answer: import("@/lib/store").ConfirmAnswer) => void = () => {}
    const onCancel = vi.fn()
    const onConfirm = vi.fn(
      () =>
        new Promise<import("@/lib/store").ConfirmAnswer>((resolve) => {
          settle = resolve
        }),
    )
    render(
      <ConfirmDiscardFilesDialog
        open
        sessionId="s1"
        paths={["notes.md", "vendor/lib"]}
        unstaged={[plain, nested]}
        onCancel={onCancel}
        onConfirm={onConfirm}
      />,
    )
    const confirmButton = screen.getByRole("button", { name: "Discard" })
    fireEvent.click(confirmButton)
    await vi.waitFor(() => expect(confirmButton.getAttribute("aria-busy")).toBe("true"))
    expect(onCancel).not.toHaveBeenCalled()

    const driven: Prose = [
      "This agent is being driven from ",
      chip("Firefox on Linux"),
      " right now.",
    ]
    settle({ kind: "refused", message: driven, notice: "error" })
    expect(await screen.findByText(/is being driven from/)).toBeTruthy()
    expect(
      screen.getAllByText("Firefox on Linux").some((el) => el.closest("code") !== null),
    ).toBe(true)
    expect(confirmButton.getAttribute("aria-busy")).not.toBe("true")
    expect(onCancel).not.toHaveBeenCalled()

    fireEvent.click(confirmButton)
    await vi.waitFor(() => expect(confirmButton.getAttribute("aria-busy")).toBe("true"))
    const locked: Prose = [
      "Git's lock ",
      chip(".git/index.lock"),
      " is held by another git process.",
    ]
    settle({ kind: "refused", message: locked, notice: "warning", retryable: true })
    expect(await screen.findByText("Try again in a moment")).toBeTruthy()
    expect(
      screen.getAllByText(".git/index.lock").some((el) => el.closest("code") !== null),
    ).toBe(true)
    expect(onCancel).not.toHaveBeenCalled()

    fireEvent.click(confirmButton)
    await vi.waitFor(() => expect(confirmButton.getAttribute("aria-busy")).toBe("true"))
    settle({ kind: "went" })
    await vi.waitFor(() => expect(onCancel).toHaveBeenCalledTimes(1))
  })
})
