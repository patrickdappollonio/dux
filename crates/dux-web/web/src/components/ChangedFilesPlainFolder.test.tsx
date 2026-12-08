// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react"
import type * as React from "react"

import type { ChangesSlice, DuxState } from "@/lib/store"
import type { ChangedFileView } from "@/lib/types"
import { chip, proseText, type Prose } from "@/lib/prose"
import { duxAnswer } from "@/test/duxAnswer"
import { menuLayout, separatorProblems } from "@/test/menuLayout"
import { installBootStubsAndMatchMedia } from "@/test/bootStubs"

const forceRefreshChanges = vi.fn(() => Promise.resolve())
const reconcileChanges = vi.fn(() => Promise.resolve())
const openEditor = vi.fn()
const toggleChangesPane = vi.fn()
const openDiscard = vi.fn()
const closeDiscard = vi.fn()

let mockState: DuxState
const mockListeners = new Set<() => void>()
function publishMockState() {
  act(() => {
    for (const listener of mockListeners) listener()
  })
}

vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  const { useSyncExternalStore } = await import("react")
  const subscribe = (listener: () => void) => {
    mockListeners.add(listener)
    return () => void mockListeners.delete(listener)
  }
  return {
    ...actual,
    useDux: () => useSyncExternalStore(subscribe, () => mockState),
    useDuxSelector: <T,>(select: (state: DuxState) => T): T =>
      useSyncExternalStore(subscribe, () => select(mockState)),
    forceRefreshChanges: () => forceRefreshChanges(),
    reconcileChanges: (...args: unknown[]) => reconcileChanges(...args),
    openEditor: (...args: unknown[]) => openEditor(...args),
    toggleChangesPane: (...args: unknown[]) => toggleChangesPane(...args),
    openDiscard: (...args: unknown[]) => openDiscard(...args),
    closeDiscard: () => closeDiscard(),
  }
})

const discardPlain = vi.fn(async (_id: string, _path: string) => undefined)
const discardPlainMany = vi.fn(async (_id: string, paths: string[]) => ({
  done: paths,
  failed: [] as { path: string; message: string }[],
}))
vi.mock("@/lib/git", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/git")>()
  return {
    ...actual,
    git: {
      ...actual.git,
      discardPlain: (id: string, path: string) => discardPlain(id, path),
      discardPlainMany: (id: string, paths: string[]) => discardPlainMany(id, paths),
    },
  }
})

const fetchFolderChildren = vi.fn()
vi.mock("@/lib/changesApi", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/changesApi")>()
  return {
    ...actual,
    fetchFolderChildren: (...args: unknown[]) => fetchFolderChildren(...args),
  }
})

const notifySuccess = vi.fn()
const notifyWarning = vi.fn()
const notifyError = vi.fn()
const notifyInfo = vi.fn()
vi.mock("@/lib/notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/notify")>()
  return {
    ...actual,
    notifySuccess: (...args: unknown[]) => notifySuccess(...args),
    notifyWarning: (...args: unknown[]) => notifyWarning(...args),
    notifyError: (...args: unknown[]) => notifyError(...args),
    notifyInfo: (...args: unknown[]) => notifyInfo(...args),
  }
})

vi.mock("@/components/SimpleTooltip", () => ({
  SimpleTooltip: ({
    children,
    content,
  }: {
    children: React.ReactElement
    content: React.ReactNode
  }) => (
    <span data-testid="tooltip-host" data-tooltip={typeof content === "string" ? content : ""}>
      {children}
    </span>
  ),
}))

installBootStubsAndMatchMedia()
vi.stubGlobal(
  "ResizeObserver",
  class {
    observe() {}
    unobserve() {}
    disconnect() {}
  },
)
if (!Element.prototype.getAnimations) {
  Element.prototype.getAnimations = () => []
}

const { ChangedFiles } = await import("./ChangedFiles")
const { ConfirmDiscardFileDialog } = await import("./ConfirmDiscardFileDialog")
const { ConfirmDiscardFilesDialog } = await import("./ConfirmDiscardFilesDialog")
const { resetExpansionsForTests } = await import("@/lib/changesExpansion")

function makeFile(path: string, additions = 5, overrides: Partial<ChangedFileView> = {}): ChangedFileView {
  return {
    path,
    status: "?",
    additions,
    deletions: 0,
    binary: false,
    diff_excluded: false,
    ...overrides,
  }
}

function makeFolder(path: string, fingerprint = "0000000000000001"): ChangedFileView {
  return {
    path,
    status: "?",
    additions: 0,
    deletions: 0,
    binary: false,
    diff_excluded: false,
    kind: "directory",
    fingerprint,
  }
}

function plainFolderState(
  unstaged: ChangedFileView[],
  opts: {
    createdByDux?: boolean
    repoStatus?: "no_repo" | "working_repo" | "inside_repo_rooted_elsewhere"
    discardTarget?: DuxState["discardTarget"]
  } = {},
): DuxState {
  const created_by_dux = opts.createdByDux ?? true
  const repo_status = opts.repoStatus ?? "no_repo"
  const changes: ChangesSlice = {
    sessionId: "made",
    phase: "loaded",
    rev: 1,
    staged: [],
    unstaged,
    error: null,
  }
  return {
    selectedSessionId: "made",
    changes,
    discardTarget: opts.discardTarget ?? null,
    spine: {
      projects: [],
      terminals: [],
      sessions: [
        {
          id: "made",
          slot_tab_id: "made-slot",
          title: "scratch-notes",
          provider: "claude",
          status: "active",
          tabs: [],
          has_output: false,
          working: false,
          typing: false,
          needs_attention: false,
          created_at: "",
          updated_at: "",
          auto_reopen_enabled: false,
          workspace: {
            kind: "folder",
            folder_path: "/data/dux/agents/scratch-notes",
            folder_label: "/data/dux/agents/scratch-notes",
            created_by_dux,
            repo_status,
            quiet_reason:
              repo_status === "no_repo"
                ? "This folder has no git repository, so there are no changes to show."
                : "",
          },
        },
      ],
    },
  } as unknown as DuxState
}

beforeEach(() => {
  vi.clearAllMocks()
  resetExpansionsForTests()
})

afterEach(() => {
  cleanup()
  resetExpansionsForTests()
})

describe("ChangedFiles for a dux-created standalone folder without git", () => {
  it("shows the empty-state card with 'No files yet' and the folder path when empty", () => {
    mockState = plainFolderState([])
    render(<ChangedFiles />)
    expect(screen.getByText("No files yet")).toBeTruthy()
    expect(
      screen.getByText("Files the agent creates in this folder show up here."),
    ).toBeTruthy()
    expect(screen.getByText("/data/dux/agents/scratch-notes")).toBeTruthy()
    expect(screen.queryByPlaceholderText("Filter files…")).toBeNull()
  })

  it("renders Files heading, Filter files… placeholder, New mark tooltip/aria-label, +N counts, and expands folders lazily", async () => {
    const dataChildren = [makeFile("data/input.json", 5), makeFile("data/output.json", 5)]
    fetchFolderChildren.mockResolvedValue({
      dir: "data",
      side: "unstaged",
      children: dataChildren,
    })

    mockState = plainFolderState([
      makeFolder("data"),
      makeFile("notes.md", 5),
      makeFile("plan.md", 6),
      makeFolder("scripts"),
    ])
    render(<ChangedFiles />)

    expect(screen.getByText("Files")).toBeTruthy()
    expect(screen.queryByText("Unstaged")).toBeNull()
    expect(screen.queryByText("Staged")).toBeNull()

    const filter = screen.getByPlaceholderText("Filter files…")
    expect(filter).toBeTruthy()

    // Status marks carry accessible name and tooltip "New", never "Untracked".
    expect(screen.getAllByRole("img", { name: "New" }).length).toBeGreaterThanOrEqual(4)
    expect(screen.queryByRole("img", { name: "Untracked" })).toBeNull()
    const tooltips = screen
      .getAllByTestId("tooltip-host")
      .map((el) => el.getAttribute("data-tooltip"))
    expect(tooltips).toContain("New")
    expect(tooltips).not.toContain("Untracked")

    // Folded folders show no count before they are opened.
    expect(screen.queryByText("0 files")).toBeNull()
    expect(screen.getByText("+5")).toBeTruthy()
    expect(screen.getByText("+6")).toBeTruthy()

    // Clicking a file row opens it the way the git pane opens a new file today.
    fireEvent.click(screen.getByText("notes.md"))
    expect(openEditor).toHaveBeenCalledWith({ kind: "agent", sessionId: "made" }, "notes.md", "diff")

    // Expanding `data/` fetches its children lazily and then shows its count and line sum.
    const dataRow = screen.getByText("data/").closest('[role="row"]') as HTMLElement
    fireEvent.click(within(dataRow).getByRole("button", { name: /^data\// }))
    await waitFor(() => expect(screen.getByText("input.json")).toBeTruthy())
    expect(screen.getByText("output.json")).toBeTruthy()
    expect(screen.getByText("2 files")).toBeTruthy()
    expect(screen.getByText("+10")).toBeTruthy()

    // A nested file inside an expanded folder stays live for the discard dialog.
    const nestedFile = makeFile("data/input.json", 4)
    mockState = plainFolderState(mockState.changes.unstaged, {
      discardTarget: { sessionId: "made", path: "data/input.json", untracked: true, row: nestedFile },
    })
    render(<ConfirmDiscardFileDialog />)
    const nestedDialog = screen.getByRole("dialog")
    expect(nestedDialog.textContent).toContain("Discard data/input.json?")
    expect(closeDiscard).not.toHaveBeenCalled()
  })

  it("offers Edit and Discard… separated by a divider on a file row, omits Stage, and omits Commit in the header menu", async () => {
    mockState = plainFolderState([makeFile("notes.md", 5), makeFolder("scripts")])
    render(<ChangedFiles />)

    // Header menu keeps Refresh and Hide; Commit, Push, Pull are absent.
    fireEvent.click(screen.getByLabelText("Changes actions"))
    const headerMenu = within(await screen.findByRole("menu"))
    expect(headerMenu.queryByText("Commit…")).toBeNull()
    expect(headerMenu.queryByText("Push")).toBeNull()
    expect(headerMenu.queryByText("Pull")).toBeNull()
    expect(headerMenu.getByText(/Refresh/i)).toBeTruthy()
    expect(headerMenu.getByText("Hide Changes pane")).toBeTruthy()
    fireEvent.keyDown(document, { key: "Escape" })

    // File row menu has Edit, separator, Discard…; Stage is absent.
    fireEvent.click(screen.getByLabelText("Actions for notes.md"))
    const rowMenuEl = await screen.findByRole("menu")
    const rowMenu = within(rowMenuEl)
    expect(rowMenu.getByText("Edit")).toBeTruthy()
    expect(rowMenu.getByText("Discard…")).toBeTruthy()
    expect(rowMenu.queryByText("Stage")).toBeNull()
    const rowLayout = menuLayout(rowMenuEl)
    expect(separatorProblems(rowLayout)).toEqual([])
    expect(rowLayout).toEqual(["Edit", "---", "Discard…"])
    fireEvent.click(rowMenu.getByText("Discard…"))
    expect(openDiscard).toHaveBeenCalledWith(
      expect.objectContaining({ sessionId: "made", path: "notes.md" }),
    )

    // Folder row menu omits Edit and any leading separator.
    fireEvent.click(screen.getByLabelText("Actions for scripts"))
    const folderMenuEl = await screen.findByRole("menu")
    const folderLayout = menuLayout(folderMenuEl)
    expect(separatorProblems(folderLayout)).toEqual([])
    expect(folderLayout).toEqual(["Discard…"])
  })

  it("selection mode offers Discard N… and Select all, without Stage or Unstage", async () => {
    mockState = plainFolderState([makeFile("plan.md", 6), makeFile("report.csv", 5)])
    render(<ChangedFiles />)

    fireEvent.click(screen.getByLabelText("Select plan.md"))
    fireEvent.click(screen.getByLabelText("Select report.csv"))

    fireEvent.click(screen.getByRole("button", { name: "2 selected" }))
    const menuEl = await screen.findByRole("menu")
    const menu = within(menuEl)
    expect(menu.getByText("Discard 2…")).toBeTruthy()
    expect(menu.getByText("Select none")).toBeTruthy()
    expect(menu.queryByText(/Stage/i)).toBeNull()
    expect(menu.queryByText(/Unstage/i)).toBeNull()
    const bulkLayout = menuLayout(menuEl)
    expect(separatorProblems(bulkLayout)).toEqual([])
    expect(bulkLayout).toEqual(["Discard 2…", "---", "Select none"])

    fireEvent.click(menu.getByText("Discard 2…"))
    const dialog = await screen.findByRole("dialog")
    const text = (dialog.textContent ?? "").replace(/\s+/g, " ")
    expect(text).toContain("Discard 2 files?")
    expect(text).toContain("2 files will be permanently DELETED from disk. This action cannot be undone.")
    expect(text).not.toMatch(/untracked|changes/i)

    fireEvent.click(within(dialog).getByRole("button", { name: "Discard" }))
    await waitFor(() => expect(discardPlainMany).toHaveBeenCalledWith("made", ["plan.md", "report.csv"]))
    await waitFor(() => expect(notifySuccess).toHaveBeenCalledTimes(1))
    const toast = proseText(notifySuccess.mock.calls[0]![0])
    expect(toast).toBe("Deleted 2 files from disk.")
  })

  it("closes a plain-folder multi-file discard as gone and reconciles on 404 unknown/file", async () => {
    const realGit = await vi.importActual<typeof import("@/lib/git")>("@/lib/git")
    const prevDiscardPlainMany = discardPlainMany.getMockImplementation()
    discardPlainMany.mockImplementation((id, paths) => realGit.git.discardPlainMany(id, paths))
    const prevFetch = globalThis.fetch
    const fetchStub = vi.fn()
    vi.stubGlobal("fetch", fetchStub)
    reconcileChanges.mockClear()
    notifyWarning.mockClear()
    notifyError.mockClear()

    try {
      mockState = plainFolderState([makeFile("plan.md", 5), makeFile("report.csv", 12)])
      render(<ChangedFiles />)
      fireEvent.click(screen.getByLabelText("Select plan.md"))
      fireEvent.click(screen.getByLabelText("Select report.csv"))
      fireEvent.click(screen.getByRole("button", { name: "2 selected" }))
      fireEvent.click(within(await screen.findByRole("menu")).getByText("Discard 2…"))
      const dialog = await screen.findByRole("dialog")
      const confirmBtn = within(dialog).getByRole("button", { name: "Discard" })

      let releaseFirst: (resp: Response) => void = () => {}
      fetchStub
        .mockImplementationOnce(() => new Promise<Response>((resolve) => (releaseFirst = resolve)))
        .mockResolvedValueOnce(
          duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "file" }, ["Gone."]),
        )
      fireEvent.click(confirmBtn)
      await waitFor(() => expect(confirmBtn.getAttribute("aria-busy")).toBe("true"))
      releaseFirst(duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "file" }, ["Gone."]))

      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull())
      expect(reconcileChanges).toHaveBeenCalledWith("made")
      expect(notifyError).not.toHaveBeenCalled()
      expect(notifyWarning).toHaveBeenCalledTimes(1)
      const goneNotice = notifyWarning.mock.calls[0]![0] as Prose
      expect(proseText(goneNotice)).toBe(
        "The file plan.md no longer exists, so nothing was done. The file report.csv no longer exists, so nothing was done.",
      )
      expect(goneNotice).toContainEqual(chip("plan.md"))
      expect(goneNotice).toContainEqual(chip("report.csv"))
    } finally {
      vi.stubGlobal("fetch", prevFetch)
      if (prevDiscardPlainMany) discardPlainMany.mockImplementation(prevDiscardPlainMany)
    }
  })

  it("single-file and single-folder discard dialogs use plain-folder wording with name chips", () => {
    const note = makeFile("notes.md", 5)
    mockState = plainFolderState([note], {
      discardTarget: { sessionId: "made", path: "notes.md", untracked: true, row: note },
    })
    const { rerender } = render(<ConfirmDiscardFileDialog />)
    const dialog = screen.getByRole("dialog")
    const text = (dialog.textContent ?? "").replace(/\s+/g, " ")
    expect(text).toContain("Discard notes.md?")
    expect(text).toContain("notes.md will be permanently DELETED from disk. This action cannot be undone.")
    expect(text).not.toMatch(/untracked|changes/i)
    expect(screen.getAllByText("notes.md").every((el) => el.closest("code") !== null)).toBe(true)

    const folder = makeFolder("data")
    mockState = plainFolderState([folder], {
      discardTarget: { sessionId: "made", path: "data", untracked: true, row: folder },
    })
    rerender(<ConfirmDiscardFileDialog />)
    const folderText = (screen.getByRole("dialog").textContent ?? "").replace(/\s+/g, " ")
    expect(folderText).toContain("Discard data/?")
    expect(folderText).toContain("data/ will be permanently DELETED from disk. This action cannot be undone.")
    expect(folderText).not.toMatch(/untracked|changes/i)
  })

  it("switches to the git view when repo_status becomes working_repo and keeps chosen no_repo folders quiet", () => {
    mockState = plainFolderState([makeFile("notes.md", 5)])
    render(<ChangedFiles />)
    expect(screen.getByText("Files")).toBeTruthy()

    mockState = plainFolderState([makeFile("notes.md", 5)], { repoStatus: "working_repo" })
    publishMockState()
    expect(screen.getByText("Unstaged")).toBeTruthy()
    expect(screen.queryByText("Files")).toBeNull()

    mockState = plainFolderState([makeFile("notes.md", 5)], {
      createdByDux: false,
      repoStatus: "no_repo",
    })
    publishMockState()
    expect(screen.getByText("No changes to show")).toBeTruthy()
  })

  it("bulk discard dialog for files and folders avoids git wording", () => {
    render(
      <ConfirmDiscardFilesDialog
        open
        plainFolder
        sessionId="made"
        paths={["notes.md", "data"]}
        unstaged={[makeFile("notes.md", 5), makeFolder("data")]}
        onCancel={() => {}}
        onConfirm={() => {}}
      />,
    )
    const text = (screen.getByRole("dialog").textContent ?? "").replace(/\s+/g, " ")
    expect(text).toContain("Discard 1 file and 1 folder?")
    expect(text).toContain(
      "1 file and 1 folder will be permanently DELETED from disk. This action cannot be undone.",
    )
    expect(text).not.toMatch(/untracked|changes/i)
  })

  it("bulk discard dialog for a single ticked plain-folder entry names it with a chip", () => {
    const { rerender } = render(
      <ConfirmDiscardFilesDialog
        open
        plainFolder
        sessionId="made"
        paths={["notes.md"]}
        unstaged={[makeFile("notes.md", 5), makeFolder("data")]}
        onCancel={() => {}}
        onConfirm={() => {}}
      />,
    )
    let text = (screen.getByRole("dialog").textContent ?? "").replace(/\s+/g, " ")
    expect(text).toContain("Discard notes.md?")
    expect(text).toContain(
      "notes.md will be permanently DELETED from disk. This action cannot be undone.",
    )
    expect(text).not.toContain("Discard 1 file?")
    expect(
      screen.getAllByText("notes.md").some((el) => el.closest("code") !== null),
    ).toBe(true)

    rerender(
      <ConfirmDiscardFilesDialog
        open={false}
        plainFolder
        sessionId="made"
        paths={[]}
        unstaged={[makeFile("notes.md", 5), makeFolder("data")]}
        onCancel={() => {}}
        onConfirm={() => {}}
      />,
    )
    rerender(
      <ConfirmDiscardFilesDialog
        open
        plainFolder
        sessionId="made"
        paths={["data"]}
        unstaged={[makeFile("notes.md", 5), makeFolder("data")]}
        onCancel={() => {}}
        onConfirm={() => {}}
      />,
    )
    text = (screen.getByRole("dialog").textContent ?? "").replace(/\s+/g, " ")
    expect(text).toContain("Discard data/?")
    expect(text).toContain(
      "data/ will be permanently DELETED from disk. This action cannot be undone.",
    )
    expect(text).not.toContain("Discard 1 folder?")
    expect(
      screen.getAllByText("data/").some((el) => el.closest("code") !== null),
    ).toBe(true)
  })

  it("renders a symlink row without line counts or Edit, refuses opening with a sentence, and lists non-UTF-8 entries without Edit", async () => {
    const linkRow = makeFile("link-dir", 0, { kind: "symlink" })
    const badUtf8Row = makeFile("bad\uFFFDname.txt", 2, { non_utf8_name: true })
    mockState = plainFolderState([badUtf8Row, linkRow])
    render(<ChangedFiles />)

    expect(screen.queryByText("No files yet")).toBeNull()
    expect(screen.getByText("bad\uFFFDname.txt")).toBeTruthy()
    expect(screen.getByText("link-dir")).toBeTruthy()
    expect(screen.queryByText("link-dir/")).toBeNull()

    // Non-UTF-8 file row offers no Edit in its menu — only Discard….
    fireEvent.click(screen.getByLabelText("Actions for bad\uFFFDname.txt"))
    const badMenuEl = await screen.findByRole("menu")
    const badLayout = menuLayout(badMenuEl)
    expect(separatorProblems(badLayout)).toEqual([])
    expect(badLayout).toEqual(["Discard…"])
    fireEvent.keyDown(document, { key: "Escape" })

    // Symlink row has no line count and no Edit menu item — only Discard….
    const linkRowEl = screen.getByText("link-dir").closest('[role="row"]') as HTMLElement
    expect(linkRowEl.textContent).not.toMatch(/\+\d/)
    fireEvent.click(screen.getByLabelText("Actions for link-dir"))
    const menuEl = await screen.findByRole("menu")
    const layout = menuLayout(menuEl)
    expect(separatorProblems(layout)).toEqual([])
    expect(layout).toEqual(["Discard…"])
    fireEvent.keyDown(document, { key: "Escape" })

    // Clicking the link row does not open the editor and explains that dux does not follow links.
    fireEvent.click(screen.getByText("link-dir"))
    expect(openEditor).not.toHaveBeenCalled()
    expect(notifyInfo).toHaveBeenCalledTimes(1)
    const notice = notifyInfo.mock.calls[0]![0]
    expect(proseText(notice)).toContain("link-dir")
    expect(proseText(notice)).toContain("does not follow links in this list")
  })

  it("refreshes open folders two levels deep for adds, in-place edits, and deletes without pressing Refresh", async () => {
    let nestedChildren = [makeFile("data/nested/deep.txt", 1)]
    fetchFolderChildren.mockImplementation(async (_id: string, dir: string) => {
      if (dir === "data") {
        return {
          dir: "data",
          side: "unstaged",
          children: [makeFolder("data/nested", "0000000000000002")],
        }
      }
      if (dir === "data/nested") {
        return { dir: "data/nested", side: "unstaged", children: nestedChildren }
      }
      throw new Error(`unexpected dir ${dir}`)
    })

    mockState = plainFolderState([makeFolder("data", "0000000000000001")])
    render(<ChangedFiles />)

    // Open `data/`, then `data/nested/`.
    const dataRow = screen.getByText("data/").closest('[role="row"]') as HTMLElement
    fireEvent.click(within(dataRow).getByRole("button", { name: /^data\// }))
    await waitFor(() => expect(screen.getByText("nested/")).toBeTruthy())
    const nestedRow = screen.getByText("nested/").closest('[role="row"]') as HTMLElement
    fireEvent.click(within(nestedRow).getByRole("button", { name: /^nested\// }))
    await waitFor(() => expect(screen.getByText("deep.txt")).toBeTruthy())
    expect(within(nestedRow).getByText("1 file")).toBeTruthy()
    expect(within(nestedRow).getByText("+1")).toBeTruthy()

    // Add a file and edit `deep.txt` in place two levels deep with unchanged parent fingerprints.
    nestedChildren = [
      makeFile("data/nested/added.txt", 3),
      makeFile("data/nested/deep.txt", 4),
    ]
    mockState = {
      ...mockState,
      changes: { ...mockState.changes, rev: 2 },
    }
    publishMockState()

    await waitFor(() => expect(screen.getByText("added.txt")).toBeTruthy())
    expect(screen.getByText("+3")).toBeTruthy()
    expect(screen.getByText("+4")).toBeTruthy()
    const nestedAfterAdd = screen.getByText("nested/").closest('[role="row"]') as HTMLElement
    expect(within(nestedAfterAdd).getByText("2 files")).toBeTruthy()
    expect(within(nestedAfterAdd).getByText("+7")).toBeTruthy()

    // Remove `added.txt` two levels deep and trigger the next refresh.
    nestedChildren = [makeFile("data/nested/deep.txt", 4)]
    mockState = {
      ...mockState,
      changes: { ...mockState.changes, rev: 3 },
    }
    publishMockState()

    await waitFor(() => expect(screen.queryByText("added.txt")).toBeNull())
    const nestedAfterRemove = screen.getByText("nested/").closest('[role="row"]') as HTMLElement
    expect(within(nestedAfterRemove).getByText("1 file")).toBeTruthy()
    expect(within(nestedAfterRemove).getByText("+4")).toBeTruthy()
  })

  it("shows no count on folded folders, shows direct file count on open folders, and tallies only listed files in the Files heading", async () => {
    fetchFolderChildren.mockImplementation(async (_id: string, dir: string) => {
      if (dir === "data") {
        return {
          dir: "data",
          side: "unstaged",
          children: [
            makeFile("data/only.csv", 3),
            makeFolder("data/sub1", "fp-sub1"),
            makeFolder("data/sub2", "fp-sub2"),
          ],
        }
      }
      if (dir === "data/sub1") {
        return {
          dir: "data/sub1",
          side: "unstaged",
          children: [makeFile("data/sub1/deep.txt", 5)],
        }
      }
      throw new Error(`unexpected dir ${dir}`)
    })

    const topNotes = makeFile("notes.md", 10)
    const topData = makeFolder("data", "fp-data")
    mockState = plainFolderState([topNotes, topData])
    render(<ChangedFiles />)

    // Before opening `data/`: unopened folder shows no count, and Files heading counts only `notes.md` (1).
    const headerRow = () => screen.getByText("Files").closest('[role="row"]') as HTMLElement
    expect(within(headerRow()).getByText("1")).toBeTruthy()
    expect(within(headerRow()).getByText("+10")).toBeTruthy()
    const unopenedData = screen.getByText("data/").closest('[role="row"]') as HTMLElement
    expect(unopenedData.textContent).not.toMatch(/file|folder/)

    // Selecting an unopened folder still offers Discard 1… in the bulk toolbar.
    fireEvent.click(screen.getByLabelText("Select data"))
    fireEvent.click(screen.getByRole("button", { name: "1 selected" }))
    const bulkMenu = within(await screen.findByRole("menu"))
    expect(bulkMenu.getByRole("menuitem", { name: "Discard 1…" }).getAttribute("aria-disabled")).not.toBe("true")
    fireEvent.keyDown(document, { key: "Escape" })
    fireEvent.click(screen.getByLabelText("Select data"))

    // Open `data/`: shows "1 file" (not "1 file, 2 folders"), and Files heading counts 2 listed files (+13).
    fireEvent.click(within(unopenedData).getByRole("button", { name: /^data\// }))
    await waitFor(() => expect(screen.getByText("only.csv")).toBeTruthy())
    const openedData = screen.getByText("data/").closest('[role="row"]') as HTMLElement
    expect(within(openedData).getByText("1 file")).toBeTruthy()
    expect(openedData.textContent).not.toContain("folder")
    expect(within(headerRow()).getByText("2")).toBeTruthy()
    expect(within(headerRow()).getByText("+13")).toBeTruthy()

    // Open `data/sub1/`: Files heading includes its listed file (3, +18) while `data/` still says "1 file".
    const sub1Row = screen.getByText("sub1/").closest('[role="row"]') as HTMLElement
    fireEvent.click(within(sub1Row).getByRole("button", { name: /^sub1\// }))
    await waitFor(() => expect(screen.getByText("deep.txt")).toBeTruthy())
    expect(within(headerRow()).getByText("3")).toBeTruthy()
    expect(within(headerRow()).getByText("+18")).toBeTruthy()
    expect(within(screen.getByText("data/").closest('[role="row"]') as HTMLElement).getByText("1 file")).toBeTruthy()

    // Fold `data/sub1/`: folded folder shows no count or +N, and Files heading drops back to 2 (+13).
    fireEvent.click(within(screen.getByText("sub1/").closest('[role="row"]') as HTMLElement).getByRole("button", { name: /^sub1\// }))
    await waitFor(() => expect(screen.queryByText("deep.txt")).toBeNull())
    const foldedSub1 = screen.getByText("sub1/").closest('[role="row"]') as HTMLElement
    expect(foldedSub1.textContent).not.toMatch(/file|folder|\+\d/)
    expect(within(headerRow()).getByText("2")).toBeTruthy()
    expect(within(headerRow()).getByText("+13")).toBeTruthy()

    // Fold `data/`: folded folder shows no count or +N, and Files heading drops back to 1 (+10).
    fireEvent.click(within(screen.getByText("data/").closest('[role="row"]') as HTMLElement).getByRole("button", { name: /^data\// }))
    await waitFor(() => expect(screen.queryByText("only.csv")).toBeNull())
    const foldedData = screen.getByText("data/").closest('[role="row"]') as HTMLElement
    expect(foldedData.textContent).not.toMatch(/file|folder|\+\d/)
    expect(within(headerRow()).getByText("1")).toBeTruthy()
    expect(within(headerRow()).getByText("+10")).toBeTruthy()
  })
})
