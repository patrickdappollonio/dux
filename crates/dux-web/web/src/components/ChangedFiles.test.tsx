// @vitest-environment jsdom
import { chip, proseText, type Prose } from "@/lib/prose"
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

import { Profiler } from "react"
import type * as React from "react"

import type { ChangesSlice, DuxState } from "@/lib/store"
import { HOVER_REVEAL, REVEAL_ROW } from "@/lib/hoverReveal"
import { duxAnswer } from "@/test/duxAnswer"
import { stubRoutedFetch } from "@/test/routedFetch"
import { stubMatchMedia, type MatchMediaStub } from "@/test/matchMedia"
import { menuLayout, separatorProblems } from "@/test/menuLayout"

// The Changes pane's "Refresh changes" item has exactly one job that a reader
// cannot see by looking at it: it must take the FORCING path. The store's
// `refreshChanges` only re-GETs, and the server answers that from the very cache
// this action exists to bypass, so an item wired to it would look like it worked
// and change nothing. Two comments in the source warn about that, and a comment
// cannot fail a build, so this mounts the component and clicks the real item.

const forceRefreshChanges = vi.fn(() => Promise.resolve())
const refreshChanges = vi.fn()
const reconcileChanges = vi.fn(() => Promise.resolve())
const openEditor = vi.fn()
const toggleChangesPane = vi.fn()
const openCommit = vi.fn()

let mockState: DuxState
// The pane subscribes selectively and is memoized, so a new state reaches it
// the way the real store delivers one: through its subscribers, not through a
// parent re-render.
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
    // Both subscribe the way the real store's do, so a component reading the
    // whole state re-renders on a change it does not read, as it would live.
    useDux: () => useSyncExternalStore(subscribe, () => mockState),
    useDuxSelector: <T,>(select: (state: DuxState) => T): T =>
      useSyncExternalStore(subscribe, () => select(mockState)),
    forceRefreshChanges: () => forceRefreshChanges(),
    refreshChanges: () => refreshChanges(),
    reconcileChanges: (...args: unknown[]) => reconcileChanges(...args),
    openEditor: (...args: unknown[]) => openEditor(...args),
    toggleChangesPane: (...args: unknown[]) => toggleChangesPane(...args),
    openCommit: (...args: unknown[]) => openCommit(...args),
  }
})

const stageMany = vi.fn(async (_id: string, paths: string[]) => ({
  done: paths,
  refused: [] as string[],
}))
const unstageMany = vi.fn(async (_id: string, paths: string[]) => ({
  done: paths,
  refused: [] as string[],
}))
const stageOne = vi.fn(async (_id: string, _path: string) => ({
  left_out_repositories: 0,
  left_out_worktrees: 0,
}))
const discardMany = vi.fn(async (_id: string, paths: string[]) => ({
  done: paths,
  failed: [] as { path: string; message: string }[],
}))
const gitPush = vi.fn(async (_id: string) => ({ kind: "made" as const, operation: null }))
const gitPull = vi.fn(async (_id: string) => ({ kind: "made" as const, operation: null }))
vi.mock("@/lib/git", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/git")>()
  return {
    ...actual,
    git: {
      ...actual.git,
      push: (id: string) => gitPush(id),
      pull: (id: string) => gitPull(id),
      stage: (...args: [string, string]) => stageOne(...args),
      stageMany: (...args: [string, string[]]) => stageMany(...args),
      unstageMany: (...args: [string, string[]]) => unstageMany(...args),
      discardMany: (...args: [string, string[]]) => discardMany(...args),
    },
  }
})

// The real tooltip only mounts its popup into a portal on hover and needs a
// ResizeObserver, which jsdom lacks. Render its `content` inline instead so a
// test can assert what a row's status slot is wired to reveal, mirroring the
// pattern used in Sidebar.test.tsx and PrBanner.test.tsx.
vi.mock("@/components/SimpleTooltip", () => ({
  SimpleTooltip: ({
    children,
    content,
  }: {
    children: React.ReactNode
    content: React.ReactNode
  }) => (
    <>
      {children}
      <span data-testid="tooltip-content">{content}</span>
    </>
  ),
}))

const notifySuccess = vi.fn()
const notifyInfo = vi.fn()
const notifyWarning = vi.fn()
const notifyError = vi.fn()
vi.mock("@/lib/notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/notify")>()
  return {
    ...actual,
    notifySuccess: (...args: unknown[]) => notifySuccess(...args),
    notifyInfo: (...args: unknown[]) => notifyInfo(...args),
    notifyWarning: (...args: unknown[]) => notifyWarning(...args),
    notifyError: (...args: unknown[]) => notifyError(...args),
  }
})

// The real store boots at import time and touches localStorage and fetch, and
// the pane renders a base-ui ScrollArea whose viewport probes APIs jsdom does
// not implement. `matches: false` plus jsdom's 1024px width put this on the
// desktop layout.
let bootMedia: MatchMediaStub | null = null

function installBootStubs() {
  const mem = new Map<string, string>()
  vi.stubGlobal("localStorage", {
    getItem: (k: string) => mem.get(k) ?? null,
    setItem: (k: string, v: string) => void mem.set(k, String(v)),
    removeItem: (k: string) => void mem.delete(k),
    clear: () => mem.clear(),
  })
  vi.stubGlobal(
    "fetch",
    vi.fn(() => Promise.reject(new Error("offline test"))),
  )
  bootMedia?.restore()
  bootMedia = stubMatchMedia()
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
}

installBootStubs()
const { ChangedFiles } = await import("./ChangedFiles")
// Imported after the boot stubs, like the component itself: the real store
// module boots at import time. `standaloneEditorHash` is the actual one (the
// mock above spreads the original), so the phone button's address is checked
// against the router's own grammar rather than a hand-written string.
const { standaloneEditorHash } = await import("@/lib/store")
const { agentRoot } = await import("@/lib/editorRoot")
const { agentRowKey, registerPaneCover, resetPaneCovers } = await import("@/lib/paneCover")

// The layout is chosen by width alone, below the md breakpoint for the phone.
function setViewportWidth(width: number) {
  Object.defineProperty(window, "innerWidth", {
    value: width,
    configurable: true,
    writable: true,
  })
}

function loadedChanges(): ChangesSlice {
  return {
    sessionId: "s1",
    phase: "loaded",
    rev: 1,
    staged: [],
    unstaged: [],
    error: null,
  }
}

// Only requests to dux's git routes reach the returned stub; see `stubRoutedFetch`.
function stubGitFetch() {
  return stubRoutedFetch((url) => url.includes("/git/"))
}

async function openActionsMenu() {
  render(<ChangedFiles />)
  fireEvent.click(screen.getByLabelText("Changes actions"))
  return within(await screen.findByRole("menu"))
}

beforeEach(() => {
  installBootStubs()
  forceRefreshChanges.mockClear()
  refreshChanges.mockClear()
  reconcileChanges.mockClear()
  openEditor.mockClear()
  toggleChangesPane.mockClear()
  openCommit.mockClear()
  stageMany.mockClear()
  unstageMany.mockClear()
  discardMany.mockClear()
  notifySuccess.mockClear()
  notifyInfo.mockClear()
  notifyWarning.mockClear()
  notifyError.mockClear()
  mockState = {
    selectedSessionId: "s1",
    changes: loadedChanges(),
  } as unknown as DuxState
})

afterEach(() => {
  cleanup()
  setViewportWidth(1024)
  window.location.hash = ""
  bootMedia?.restore()
  bootMedia = null
  vi.unstubAllGlobals()
})

describe("the Changes pane's Refresh changes action", () => {
  it("forces the server to ask git again rather than re-reading its cache", async () => {
    const menu = await openActionsMenu()

    fireEvent.click(menu.getByText("Refresh changes"))

    expect(forceRefreshChanges).toHaveBeenCalledTimes(1)
    expect(refreshChanges).not.toHaveBeenCalled()
  })

  it("keeps the leading icon the menu conventions require, and no ellipsis", async () => {
    const menu = await openActionsMenu()

    const item = menu.getByText("Refresh changes").closest('[role="menuitem"]')
    expect(item).toBeTruthy()
    expect(item!.querySelector("svg")).toBeTruthy()
    // A trailing "…" marks an item that opens a dialog or needs confirming.
    // This one does neither.
    expect(item!.textContent?.endsWith("…")).toBe(false)
  })
})

describe("the Changes pane's Push and Pull", () => {
  it.each([
    ["Push", gitPush, gitPull],
    ["Pull", gitPull, gitPush],
  ] as const)("%s sends its own request for the agent", async (text, sent, other) => {
    gitPush.mockClear()
    gitPull.mockClear()
    const menu = await openActionsMenu()

    fireEvent.click(menu.getByText(text))

    await waitFor(() => expect(sent).toHaveBeenCalledWith("s1"))
    expect(sent).toHaveBeenCalledTimes(1)
    expect(other).not.toHaveBeenCalled()
  })
})

describe("the Changes pane while no branch is checked out", () => {
  function managedState(branch: string, noBranchCheckedOut: boolean | undefined) {
    return {
      selectedSessionId: "s1",
      changes: {
        ...loadedChanges(),
        unstaged: [
          {
            path: "src/app.ts",
            status: "M",
            additions: 1,
            deletions: 0,
            binary: false,
          },
        ],
      },
      spine: {
        projects: [],
        terminals: [],
        sessions: [
          {
            id: "s1",
            slot_tab_id: "s1",
            title: "",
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
              kind: "managed",
              project_id: "p1",
              branch_name: branch,
              initial_branch: branch,
              branch_provenance: "created",
              source_branch: "main",
              worktree_path: "/home/someone/wt",
              ...(noBranchCheckedOut === undefined
                ? {}
                : { no_branch_checked_out: noBranchCheckedOut }),
            },
          },
        ],
      },
    } as unknown as DuxState
  }

  it("heads the pane with a notice naming the branch dux keeps showing", () => {
    mockState = managedState("feat-login", true)
    render(<ChangedFiles />)
    const notice = screen.getByTestId("no-branch-checked-out")
    expect(within(notice).getByText("No branch checked out")).toBeTruthy()
    expect(notice.textContent).toContain(
      "dux keeps showing feat-login until one is checked out again.",
    )
    const chip = notice.querySelector('[data-slot="inline-code"]')
    expect(chip?.textContent).toBe("feat-login")
    // A long branch name must be free to wrap inside the strip.
    expect(chip?.className).not.toContain("whitespace-nowrap")
    // It sits above the filter, as the first thing under the header.
    const filter = screen.getByLabelText("Filter changed files")
    expect(
      notice.compareDocumentPosition(filter) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy()
    // Flush under the header, so a phone's toasts start below it too.
    expect(notice.hasAttribute("data-toast-clear")).toBe(true)
  })

  it("is absent while a branch is checked out", () => {
    mockState = managedState("feat-login", false)
    render(<ChangedFiles />)
    expect(screen.queryByTestId("no-branch-checked-out")).toBeNull()
    expect(screen.queryByText("No branch checked out")).toBeNull()
  })

  it("is absent when a server that predates the fact says nothing", () => {
    mockState = managedState("feat-login", undefined)
    render(<ChangedFiles />)
    expect(screen.queryByTestId("no-branch-checked-out")).toBeNull()
  })

  it("goes away once a branch is checked out again", () => {
    mockState = managedState("feat-login", true)
    render(<ChangedFiles />)
    expect(screen.getByTestId("no-branch-checked-out")).toBeTruthy()
    mockState = managedState("feat-login", false)
    publishMockState()
    expect(screen.queryByTestId("no-branch-checked-out")).toBeNull()
  })
})

describe("ChangedFiles for a standalone agent", () => {
  function standaloneState(
    repo_status: "working_repo" | "no_repo" | "inside_repo_rooted_elsewhere",
    quiet_reason: string,
  ) {
    return {
      selectedSessionId: "sa1",
      changes: { ...loadedChanges(), sessionId: "sa1" },
      spine: {
        projects: [],
        terminals: [],
        sessions: [
          {
            id: "sa1",
            slot_tab_id: "sa1",
            title: "notes",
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
              folder_path: "/home/someone/notes",
              folder_label: "~/notes",
              repo_status,
              quiet_reason,
            },
          },
        ],
      },
    } as unknown as DuxState
  }

  // A folder with no repository is QUIET, and it says why in the folder's own
  // words. The old error path reported "the repository is busy" once per poll,
  // which is a lie about a folder that simply has no repository.
  it("says why the region is quiet, and never that a repository is busy", () => {
    mockState = standaloneState(
      "no_repo",
      "This folder has no git repository, so there are no changes to show.",
    )
    render(<ChangedFiles />)
    expect(screen.getByText(/no git repository/)).toBeTruthy()
    expect(screen.queryByText(/busy/i)).toBeNull()
    // And it names the folder, so the sentence is about something the user can
    // see rather than an abstraction.
    expect(screen.getByText(/~\/notes/)).toBeTruthy()
  })

  it("says which quiet this is for a folder inside somebody else's repository", () => {
    mockState = standaloneState(
      "inside_repo_rooted_elsewhere",
      "This folder sits inside a repository rooted elsewhere, so dux shows no changes for it.",
    )
    render(<ChangedFiles />)
    expect(screen.getByText(/rooted elsewhere/)).toBeTruthy()
  })

  it("renders the ordinary changes view when the folder is a repository", () => {
    mockState = standaloneState("working_repo", "")
    render(<ChangedFiles />)
    expect(screen.queryByText(/no git repository/)).toBeNull()
    expect(screen.getByLabelText("Changes actions")).toBeTruthy()
  })

  // Push and Pull publish a BRANCH, which this agent does not have even in a
  // real repository. Absent rather than on screen and refused on click by the
  // server. Committing stays: that is folder work.
  it("offers Commit but neither Push nor Pull, even in a repository folder", async () => {
    mockState = standaloneState("working_repo", "")
    render(<ChangedFiles />)
    fireEvent.click(screen.getByLabelText("Changes actions"))
    const menu = within(await screen.findByRole("menu"))
    expect(menu.getByText("Commit…")).toBeTruthy()
    expect(menu.queryByText("Push")).toBeNull()
    expect(menu.queryByText("Pull")).toBeNull()
  })
})

// A quiet pane is still a pane: its title and its ⋯ stay, so it can be hidden
// and the editor reached, and the git items stay on screen greyed out with the
// reason, because they come back once the folder has a repository.
describe("the Changes pane header in a quiet state", () => {
  function sessionWith(workspace: Record<string, unknown>): DuxState {
    return {
      selectedSessionId: "q1",
      changes: { ...loadedChanges(), sessionId: "q1" },
      spine: {
        projects: [],
        terminals: [],
        sessions: [
          {
            id: "q1",
            slot_tab_id: "q1",
            title: "quiet",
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
            workspace,
          },
        ],
      },
    } as unknown as DuxState
  }
  const folderAt = (repo_status: string, quiet_reason: string) =>
    sessionWith({
      kind: "folder",
      folder_path: "/home/someone/src",
      folder_label: "~/src",
      repo_status,
      quiet_reason,
    })
  const missingWorkingCopy = () =>
    sessionWith({
      kind: "managed",
      project_id: "p1",
      branch_name: "feature/x",
      initial_branch: "feature/x",
      branch_provenance: "created",
      source_branch: "main",
      worktree_path: "/managed/wt",
      worktree_missing: true,
      quiet_reason: "The working copy at /managed/wt no longer exists on disk.",
    })

  const folderStates = [
    {
      status: "no_repo",
      sentence: "This folder has no git repository, so there are no changes to show.",
      reason: "This folder has no git repository.",
    },
    {
      status: "inside_repo_rooted_elsewhere",
      sentence: "This folder sits inside a repository rooted elsewhere, so dux shows no changes for it.",
      reason: "This folder sits inside a repository rooted elsewhere.",
    },
    {
      status: "indeterminate",
      sentence: "dux could not consult git about this folder, so it cannot say whether it has changes.",
      reason: "dux could not consult git about this folder.",
    },
    {
      status: "unprobed",
      sentence: "dux is still looking at this folder to see whether it is a git repository.",
      reason: "dux is still looking at this folder.",
    },
    {
      status: "missing",
      sentence: "The folder ~/src no longer exists on disk.",
      reason: "This folder no longer exists on disk.",
    },
  ]

  async function openMenu() {
    fireEvent.click(screen.getByLabelText("Changes actions"))
    return within(await screen.findByRole("menu"))
  }
  const itemOf = (menu: ReturnType<typeof within>, text: string) =>
    menu.getByText(text).closest('[role="menuitem"]') as HTMLElement
  // A disabled item's reason is the element its aria-describedby names, so a
  // screen reader hears why on the item itself.
  const reasonOf = (item: HTMLElement) => {
    const id = item.getAttribute("aria-describedby")
    return id ? document.getElementById(id)?.textContent ?? null : null
  }

  for (const { status, sentence, reason } of folderStates) {
    it(`keeps the title and the ⋯ above the quiet sentence (${status})`, () => {
      mockState = folderAt(status, sentence)
      render(<ChangedFiles />)
      expect(screen.getByText("Changes")).toBeTruthy()
      expect(screen.getByLabelText("Changes actions")).toBeTruthy()
      expect(screen.getByText(sentence)).toBeTruthy()
      expect(screen.getByText("~/src")).toBeTruthy()
    })

    it(`greys out the git items with the reason, and keeps Hide (${status})`, async () => {
      mockState = folderAt(status, sentence)
      render(<ChangedFiles />)
      const menu = await openMenu()
      for (const text of ["Commit…", "Refresh changes"]) {
        const item = itemOf(menu, text)
        expect(item.getAttribute("aria-disabled"), text).toBe("true")
        expect(reasonOf(item), text).toBe(reason)
      }
      expect(menu.getByText(reason)).toBeTruthy()
      // Branch identity stays absent for a standalone agent, quiet or not.
      expect(menu.queryByText("Push")).toBeNull()
      expect(menu.queryByText("Pull")).toBeNull()
      const hide = itemOf(menu, "Hide Changes pane")
      expect(hide.getAttribute("aria-disabled")).not.toBe("true")
      fireEvent.click(hide)
      expect(toggleChangesPane).toHaveBeenCalledTimes(1)
    })
  }

  it("says the reason through the shared menu reason", async () => {
    mockState = folderAt("no_repo", folderStates[0]!.sentence)
    render(<ChangedFiles />)
    const menu = await openMenu()
    const reason = menu.getByText("This folder has no git repository.")
    expect(reason.getAttribute("data-slot")).toBe("menu-reason")
    expect(itemOf(menu, "Commit…").getAttribute("aria-describedby")).toBe(reason.id)
  })

  // One verdict for the body and the menu: an empty sentence is not quiet in
  // either, so the list renders and the menu stays live together.
  it("treats an empty quiet sentence as not quiet in the body and the menu alike", async () => {
    mockState = folderAt("no_repo", "")
    render(<ChangedFiles />)
    expect(screen.queryByText("No changes to show")).toBeNull()
    expect(screen.getByText("No changes")).toBeTruthy()
    const menu = await openMenu()
    expect(itemOf(menu, "Refresh changes").getAttribute("aria-disabled")).not.toBe("true")
  })

  it("keeps the editor open to a folder that is there but has no repository", () => {
    mockState = folderAt("no_repo", folderStates[0]!.sentence)
    render(<ChangedFiles />)
    const button = editorControl()
    expect(button.hasAttribute("disabled")).toBe(false)
    fireEvent.click(button)
    expect(openEditor).toHaveBeenCalledWith({ kind: "agent", sessionId: "q1" })
  })

  it("greys out the editor, with the reason, once the folder is gone", async () => {
    mockState = folderAt("missing", folderStates[4]!.sentence)
    render(<ChangedFiles />)
    const button = editorControl()
    expect(button.hasAttribute("disabled")).toBe(true)
    expect(screen.queryByText("This folder no longer exists on disk.")).toBeNull()
    act(() => button.parentElement!.focus())
    expect(
      (await screen.findAllByText("This folder no longer exists on disk.")).length,
    ).toBeGreaterThan(0)
  })

  // A managed agent keeps its branch features, so its Push and Pull are on
  // screen; with the working copy gone they are greyed out like the rest.
  it("greys out Push and Pull too for a managed working copy that is gone", async () => {
    mockState = missingWorkingCopy()
    render(<ChangedFiles />)
    expect(
      screen.getByText("The working copy at /managed/wt no longer exists on disk."),
    ).toBeTruthy()
    const menu = await openMenu()
    for (const text of ["Commit…", "Push", "Pull", "Refresh changes"]) {
      const item = itemOf(menu, text)
      expect(item.getAttribute("aria-disabled"), text).toBe("true")
      expect(reasonOf(item), text).toBe("This working copy no longer exists on disk.")
    }
    expect(editorControl().hasAttribute("disabled")).toBe(true)
  })

  it("keeps the header while the changes load and when they fail to", () => {
    mockState = {
      selectedSessionId: "s1",
      changes: { ...loadedChanges(), phase: "loading" },
    } as unknown as DuxState
    render(<ChangedFiles />)
    expect(screen.getByText("Loading changes…")).toBeTruthy()
    expect(screen.getByLabelText("Changes actions")).toBeTruthy()
    cleanup()

    mockState = {
      selectedSessionId: "s1",
      changes: { ...loadedChanges(), phase: "error", error: "git exploded" },
    } as unknown as DuxState
    render(<ChangedFiles />)
    expect(screen.getByText("git exploded")).toBeTruthy()
    expect(screen.getByLabelText("Changes actions")).toBeTruthy()
  })

  it("gives the failed listing's Refresh the touch floor", () => {
    mockState = {
      selectedSessionId: "s1",
      changes: { ...loadedChanges(), phase: "error", error: "git exploded" },
    } as unknown as DuxState
    render(<ChangedFiles />)
    const classes = screen.getByRole("button", { name: "Refresh" }).className.split(/\s+/)
    expect(classes).toContain("pointer-coarse:min-h-10")
    expect(classes).toContain("max-md:min-h-10")
  })

  it("carries the editor's reason onto its folded menu items", async () => {
    const restore = headerWidth(120)
    try {
      mockState = folderAt("missing", folderStates[4]!.sentence)
      render(<ChangedFiles />)
      const menu = await openMenu()
      const item = itemOf(menu, "Open editor")
      expect(item.getAttribute("aria-disabled")).toBe("true")
      expect(reasonOf(item)).toBe("This folder no longer exists on disk.")
      // The git items share the sentence, which the menu says once, first.
      expect(menu.getAllByText("This folder no longer exists on disk.")).toHaveLength(1)
      const layout = menuLayout(screen.getByRole("menu"))
      expect(layout[0]).toBe("reason: This folder no longer exists on disk.")
      expect(layout[1]).toBe("---")
      expect(separatorProblems(layout)).toEqual([])
    } finally {
      restore()
    }
  })

  it("keeps the header over the ordinary no-changes state, with every item live", async () => {
    render(<ChangedFiles />)
    expect(screen.getByText("No changes")).toBeTruthy()
    const menu = await openMenu()
    expect(itemOf(menu, "Refresh changes").getAttribute("aria-disabled")).not.toBe("true")
    expect(itemOf(menu, "Refresh changes").getAttribute("aria-describedby")).toBeNull()
  })
})

function withFiles(
  staged: Array<[string, string]>,
  unstaged: Array<[string, string]>,
): DuxState {
  const view = ([path, status]: [string, string]) => ({
    path,
    status,
    additions: 1,
    deletions: 0,
    binary: false,
  })
  return {
    selectedSessionId: "s1",
    changes: {
      ...loadedChanges(),
      staged: staged.map(view),
      unstaged: unstaged.map(view),
    },
  } as unknown as DuxState
}

function check(path: string) {
  fireEvent.click(screen.getByLabelText(`Select ${path}`))
}

function bar() {
  return within(screen.getByRole("toolbar", { name: "Actions for the selected files" }))
}

function selectionButton() {
  return bar().getByRole("button", { name: /selected$/ })
}

// The verbs live in the selection button's menu, which closes on every pick,
// so this opens it whenever it is not already open.
function selectionMenu() {
  if (!screen.queryByRole("menu")) fireEvent.click(selectionButton())
  return within(screen.getByRole("menu"))
}

describe("the changes pane's multi-select", () => {
  beforeEach(() => {
    mockState = withFiles(
      [["staged.ts", "M"]],
      [["a.ts", "M"], ["b.ts", "??"]],
    )
  })

  it("shows the bulk bar with the verb and the count once files are checked", () => {
    render(<ChangedFiles />)
    expect(
      screen.queryByRole("toolbar", { name: "Actions for the selected files" }),
    ).toBeNull()

    check("a.ts")
    check("b.ts")

    expect(selectionMenu().getByRole("menuitem", { name: "Stage 2" })).toBeTruthy()
    expect(selectionMenu().getByRole("menuitem", { name: "Discard 2…" })).toBeTruthy()
  })

  // One request per verb: the batch route stages the lot in one git call and
  // broadcasts once. A per-file loop would churn the pane.
  //
  // And it says nothing: the rows cross from Unstaged to Staged in the pane
  // the click happened in, so a toast restating it is noise.
  it("stages every checked path in one request and says nothing", async () => {
    render(<ChangedFiles />)
    check("a.ts")
    check("b.ts")
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Stage 2" }))
    await act(() => stageMany.mock.results[0]!.value as Promise<unknown>)

    expect(stageMany).toHaveBeenCalledTimes(1)
    expect(stageMany).toHaveBeenCalledWith("s1", ["a.ts", "b.ts"])
    expect(notifySuccess).not.toHaveBeenCalled()
    expect(notifyError).not.toHaveBeenCalled()
  })

  // The acted paths leave the set the moment the server says yes, so the bar
  // cannot be clicked a second time on files that have already moved.
  it("sends nothing on a second click after a success", async () => {
    render(<ChangedFiles />)
    check("a.ts")
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Stage 1" }))
    await act(() => stageMany.mock.results[0]!.value as Promise<unknown>)

    expect(
      screen.queryByRole("toolbar", { name: "Actions for the selected files" }),
    ).toBeNull()
    expect(stageMany).toHaveBeenCalledTimes(1)
  })

  // A tick that lands while a verb is in flight survives the response: the
  // selection is written from the state at that moment, not from the render
  // that started the request.
  it("keeps a box ticked while a request was already in flight", async () => {
    let land: (result: { done: string[]; refused: string[] }) => void = () => {}
    stageMany.mockImplementationOnce(
      () =>
        new Promise<{ done: string[]; refused: string[] }>((resolve) => {
          land = resolve
        }),
    )
    render(<ChangedFiles />)
    check("a.ts")
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Stage 1" }))

    check("b.ts")
    expect(selectionMenu().getByRole("menuitem", { name: "Stage 2" })).toBeTruthy()

    await act(async () => {
      land({ done: ["a.ts"], refused: [] })
    })

    expect(selectionMenu().getByRole("menuitem", { name: "Stage 1" })).toBeTruthy()
    expect(
      screen.getByLabelText("Select b.ts").getAttribute("aria-checked"),
    ).toBe("true")
  })

  it("unstages from the staged section with its own verb", async () => {
    render(<ChangedFiles />)
    check("staged.ts")
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Unstage 1" }))
    await act(() => unstageMany.mock.results[0]!.value as Promise<unknown>)

    expect(unstageMany).toHaveBeenCalledWith("s1", ["staged.ts"])
  })

  it("warns once, not per file, when the server could not act on everything", async () => {
    stageMany.mockResolvedValueOnce({ done: ["a.ts"], refused: ["b.ts"] })
    render(<ChangedFiles />)
    check("a.ts")
    check("b.ts")
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Stage 2" }))
    await act(() => stageMany.mock.results[0]!.value as Promise<unknown>)

    expect(notifyWarning).toHaveBeenCalledTimes(1)
    expect(notifySuccess).not.toHaveBeenCalled()
  })

  // While a verb is in flight the bar says so and refuses a second start: the
  // buttons are disabled, the acting one is aria-busy, and it wears the row's
  // spinner idiom.
  it("marks the bar busy while a verb is in flight", async () => {
    let land: (result: { done: string[]; refused: string[] }) => void = () => {}
    stageMany.mockImplementationOnce(
      () =>
        new Promise<{ done: string[]; refused: string[] }>((resolve) => {
          land = resolve
        }),
    )
    render(<ChangedFiles />)
    check("a.ts")
    check("staged.ts")
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Stage 1" }))

    // The menu closed on the pick, so the button that stays on screen says it.
    expect(selectionButton().getAttribute("aria-busy")).toBe("true")
    expect(selectionButton().querySelector('svg[class*="animate-spin"]')).toBeTruthy()
    const staging = selectionMenu().getByRole("menuitem", { name: "Stage 1" })
    expect(staging.getAttribute("aria-busy")).toBe("true")
    expect(staging.getAttribute("aria-disabled")).toBe("true")
    expect(staging.querySelector('svg[class*="animate-spin"]')).toBeTruthy()
    // The other verb is disabled too, so nothing else can start behind it.
    const unstaging = selectionMenu().getByRole("menuitem", { name: "Unstage 1" })
    expect(unstaging.getAttribute("aria-disabled")).toBe("true")
    expect(unstaging.getAttribute("aria-busy")).toBe("false")

    await act(async () => {
      land({ done: ["a.ts"], refused: [] })
    })

    expect(
      selectionMenu().getByRole("menuitem", { name: "Unstage 1" }).hasAttribute("aria-disabled"),
    ).toBe(false)
  })

  // A request that never reached an answer is one error toast, not a success
  // and not one per file.
  it("raises a single error toast when the request itself fails", async () => {
    stageMany.mockRejectedValueOnce(new Error("git is busy"))
    render(<ChangedFiles />)
    check("a.ts")
    check("b.ts")
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Stage 2" }))
    await act(async () => {
      await Promise.resolve()
    })

    expect(notifyError).toHaveBeenCalledTimes(1)
    expect(notifyError).toHaveBeenCalledWith("git is busy")
    expect(notifySuccess).not.toHaveBeenCalled()
    expect(notifyWarning).not.toHaveBeenCalled()
  })

  it("empties both sections when Clear is pressed", () => {
    render(<ChangedFiles />)
    check("a.ts")
    check("staged.ts")
    expect(selectionMenu().getByRole("menuitem", { name: "Stage 1" })).toBeTruthy()
    expect(selectionMenu().getByRole("menuitem", { name: "Unstage 1" })).toBeTruthy()

    fireEvent.click(screen.getByRole("button", { name: "Clear selection" }))

    expect(
      screen.queryByRole("toolbar", { name: "Actions for the selected files" }),
    ).toBeNull()
  })

  // One row that never wraps: the count on one button whose menu holds the
  // verbs, and a clear button beside it.
  it("acts on the selection from one counted button and its menu", () => {
    render(<ChangedFiles />)
    check("a.ts")
    check("b.ts")
    check("staged.ts")

    expect(bar().getAllByRole("button")).toHaveLength(2)
    expect(selectionButton().textContent).toBe("3 selected")
    const clear = bar().getByRole("button", { name: "Clear selection" })
    expect(within(clear.parentElement!).getByTestId("tooltip-content").textContent).toBe(
      "Clear selection",
    )

    const menu = selectionMenu()
    expect(menu.getAllByRole("menuitem").map((item) => item.textContent)).toEqual([
      "Stage 2",
      "Unstage 1",
      "Discard 2…",
      "Select none",
    ])
    expect(menu.getAllByRole("separator")).toHaveLength(2)
    for (const item of menu.getAllByRole("menuitem")) {
      expect(item.querySelector("svg")).toBeTruthy()
    }
  })

  it("gives both selection controls one height and the family's floor on touch and at phone width", () => {
    render(<ChangedFiles />)
    check("a.ts")
    const selection = selectionButton().className.split(/\s+/)
    expect(selection).toEqual(
      expect.arrayContaining(["h-9", "max-md:min-h-10", "pointer-coarse:min-h-10"]),
    )
    const clear = bar().getByRole("button", { name: "Clear selection" }).className.split(/\s+/)
    expect(clear).toEqual(
      expect.arrayContaining(["size-9", "max-md:min-h-10", "pointer-coarse:min-h-10"]),
    )
  })

  // jsdom lays nothing out, so what lets the count shorten is read from the
  // classes: the button may shrink below its words, which end in an ellipsis.
  it("shortens the selection's count with an ellipsis in a narrow pane", () => {
    render(<ChangedFiles />)
    check("a.ts")
    const selection = selectionButton()
    const classes = selection.className.split(/\s+/)
    expect(classes).toContain("min-w-0")
    expect(classes).not.toContain("shrink-0")
    const words = within(selection).getByText("1 selected")
    expect(words).not.toBe(selection)
    expect(words.className.split(/\s+/)).toEqual(expect.arrayContaining(["min-w-0", "truncate"]))
  })

  // The checkbox and the row mean different things, and base-ui re-dispatches a
  // click on the root's hidden input, so both clicks have to stop at the
  // wrapper or every tick would open a diff.
  it("never opens the diff when the checkbox itself is clicked", () => {
    render(<ChangedFiles />)
    check("a.ts")
    expect(openEditor).not.toHaveBeenCalled()
  })

  // A computer opens the in-page overlay. A phone has no overlay, so the
  // same tab moves to the standalone editor's address, in diff mode.
  it.each([
    {
      layout: "a computer",
      width: 1024,
      overlayCalls: [[{ kind: "agent", sessionId: "s1" }, "a.ts", "diff"]],
      hash: "",
    },
    {
      layout: "a phone",
      width: 400,
      overlayCalls: [],
      hash: "#/editor/agent/s1/diff/a.ts",
    },
  ])("still opens the diff when the row is clicked, on $layout", ({ width, overlayCalls, hash }) => {
    setViewportWidth(width)
    render(<ChangedFiles />)
    fireEvent.click(screen.getByText("a.ts"))
    expect(openEditor.mock.calls).toEqual(overlayCalls)
    expect(window.location.hash).toBe(hash)
  })

  // The leading slot belongs to the status marker again. The checkbox lives IN
  // that slot rather than in a column of its own, so nothing on the row moved
  // to make room for multi-select.
  it("keeps the status marker in the row's leading slot, before the path", () => {
    render(<ChangedFiles />)
    const path = screen.getByText("a.ts")
    const row = path.closest('[role="row"]')!
    const marker = within(row as HTMLElement).getByRole("img", { name: "Modified" })
    expect(
      path.compareDocumentPosition(marker) & Node.DOCUMENT_POSITION_PRECEDING,
    ).toBeTruthy()
  })

  // The checkbox is ALWAYS in the DOM, never display-swapped: a keyboard user
  // has to be able to reach it on a row nobody is hovering, and jsdom cannot
  // hover at all.
  it("renders a focusable checkbox on an unhovered, unchecked row", () => {
    render(<ChangedFiles />)
    const box = screen.getByLabelText("Select a.ts")
    expect(box.getAttribute("aria-checked")).toBe("false")
    box.focus()
    expect(document.activeElement).toBe(box)
  })

  it("puts the checkbox in the leading slot, sharing it with the marker", () => {
    render(<ChangedFiles />)
    const path = screen.getByText("a.ts")
    const box = screen.getByLabelText("Select a.ts")
    const marker = within(
      path.closest('[role="row"]') as HTMLElement,
    ).getByRole("img", { name: "Modified" })
    expect(
      path.compareDocumentPosition(box) & Node.DOCUMENT_POSITION_PRECEDING,
    ).toBeTruthy()
    expect(box.parentElement!.contains(marker)).toBe(true)
  })

  it("ticks the row when the checkbox is clicked", () => {
    render(<ChangedFiles />)
    const box = screen.getByLabelText("Select a.ts")
    fireEvent.click(box)
    expect(box.getAttribute("aria-checked")).toBe("true")
  })

  // On a mouse the slot stays small and its click halo is suppressed, so a
  // near-miss lands on the row's open-diff click rather than on a checkbox the
  // user cannot see reaching that far. These are class pins: what the geometry
  // actually measures is proven in the preview container, not by these strings.
  it("keeps the desktop slot small with the checkbox halo suppressed", () => {
    render(<ChangedFiles />)
    const box = screen.getByLabelText("Select a.ts")
    expect(box.className).toContain("after:hidden")
    expect(box.parentElement!.className).toContain("w-5")
    expect(box.parentElement!.className).toContain("h-5")
  })

  // The reveal is keyed on KEYBOARD focus of the checkbox, never focus-within
  // on the row: focus-within also fires when the row's ellipsis menu closes
  // back onto its trigger, and when a mouse tick leaves the checkbox focused,
  // stranding that row showing a checkbox and no marker.
  it("reveals on keyboard focus of the checkbox, never on row focus-within", () => {
    render(<ChangedFiles />)
    const box = screen.getByLabelText("Select a.ts")
    // The fading wrapper around the marker, not the marker glyph itself.
    const markerWrap = box.parentElement!.querySelector('[role="img"]')!
      .parentElement!
    for (const el of [box, markerWrap]) {
      expect(el.className).toContain("group-has-[[data-slot=checkbox]:focus-visible]:")
      expect(el.className).not.toContain("group-focus-within:")
    }
  })

  // Both of the row's hover reveals, this slot and the trailing ellipsis, run
  // on the same duration and easing so they arrive together.
  it("matches the trailing ellipsis's reveal timing", () => {
    render(<ChangedFiles />)
    const box = screen.getByLabelText("Select a.ts")
    expect(box.className).toContain("duration-200")
    expect(box.className).toContain("ease-out")
  })

  // The marker is pointer-transparent and fades on the very hover that would
  // have opened its own tooltip, so the status word lives on the slot around
  // it instead.
  it("names the file's status in the slot's tooltip", () => {
    render(<ChangedFiles />)
    const row = screen.getByText("a.ts").closest('[role="row"]') as HTMLElement
    const tip = within(row).getByTestId("tooltip-content")
    expect(tip.textContent).toBe("Modified")
    // Its trigger is the whole SLOT, the box holding both the marker and the
    // checkbox, not the pointer-transparent marker inside it.
    expect(
      tip.previousElementSibling!.contains(screen.getByLabelText("Select a.ts")),
    ).toBe(true)
    // And the marker no longer carries a second tooltip of its own.
    expect(within(row).getAllByTestId("tooltip-content")).toHaveLength(1)
  })

  // The counts follow the path inside its row, so a screen reader reads the
  // name first; where they sit on the row is the browser checks' to measure.
  it("puts the path's counts after it in its row", () => {
    render(<ChangedFiles />)
    const path = screen.getByText("a.ts")
    const row = path.closest('[role="row"]') as HTMLElement
    const counts = within(row).getByText("+1")
    expect(
      path.compareDocumentPosition(counts) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy()
  })

  it("keeps the header ellipsis the only surface-scoped one while the bar shows", () => {
    render(<ChangedFiles />)
    check("a.ts")
    expect(screen.getAllByLabelText("Changes actions")).toHaveLength(1)
    expect(bar().queryByLabelText(/actions/i)).toBeNull()
  })

  it("drops a checked path once a refresh moves it to the other section", () => {
    render(<ChangedFiles />)
    check("a.ts")
    expect(selectionMenu().getByRole("menuitem", { name: "Stage 1" })).toBeTruthy()

    mockState = withFiles([["staged.ts", "M"], ["a.ts", "M"]], [["b.ts", "??"]])
    publishMockState()

    expect(
      screen.queryByRole("toolbar", { name: "Actions for the selected files" }),
    ).toBeNull()
  })

  it("scopes checked paths to their session and restores them on return", () => {
    render(<ChangedFiles />)
    check("a.ts")

    const second = withFiles([], [["other.ts", "M"]])
    mockState = {
      ...second,
      selectedSessionId: "s2",
      changes: { ...second.changes, sessionId: "s2" },
    }
    publishMockState()

    expect(
      screen.queryByRole("toolbar", { name: "Actions for the selected files" }),
    ).toBeNull()
    expect(screen.getByLabelText("Select other.ts").getAttribute("aria-checked")).toBe(
      "false",
    )

    mockState = withFiles(
      [["staged.ts", "M"]],
      [["a.ts", "M"], ["b.ts", "??"]],
    )
    publishMockState()

    expect(screen.getByLabelText("Select a.ts").getAttribute("aria-checked")).toBe(
      "true",
    )
    expect(selectionMenu().getByRole("menuitem", { name: "Stage 1" })).toBeTruthy()
  })

  it("drops every attempted path after a partial bulk result", async () => {
    stageMany.mockResolvedValueOnce({ done: ["a.ts"], refused: ["b.ts"] })
    render(<ChangedFiles />)
    check("a.ts")
    check("b.ts")

    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Stage 2" }))
    await act(() => stageMany.mock.results[0]!.value as Promise<unknown>)

    expect(
      screen.queryByRole("toolbar", { name: "Actions for the selected files" }),
    ).toBeNull()
    // The path is a chip, not text spliced into a plain string.
    const notice = notifyWarning.mock.calls[0]![0] as Prose
    expect(proseText(notice)).toBe(
      "1 file staged. 1 file had already left the list, starting with b.ts.",
    )
    expect(notice).toContainEqual(chip("b.ts"))
  })

  // A partial batch uses dux's own chips sentence (never plain-string reasons)
  // and keeps the refused name as a chip even when no sentence arrived.
  it("keeps the refused path as a chip in a partial bulk stage instead of splicing plain reasons", async () => {
    const plainReason =
      'There is nothing in "b.ts/" to stage: it holds only repositories of their own.'
    const duxSaid: Prose = [
      "Staged 1 file, but could not stage ",
      chip("b.ts"),
      ". Refresh the changes to see what remains.",
    ]
    stageMany.mockResolvedValueOnce({
      done: ["a.ts"],
      refused: ["b.ts"],
      reasons: { "b.ts": plainReason },
      said: duxSaid,
    })
    render(<ChangedFiles />)
    check("a.ts")
    check("b.ts")

    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Stage 2" }))
    await act(() => stageMany.mock.results[0]!.value as Promise<unknown>)

    expect(notifyWarning.mock.calls[0]![0]).toEqual(duxSaid)
    expect(proseText(notifyWarning.mock.calls[0]![0] as Prose)).not.toContain(plainReason)

    // Without a server sentence, the fallback still uses a chip and never splices plain reasons.
    notifyWarning.mockClear()
    stageMany.mockResolvedValueOnce({
      done: ["a.ts"],
      refused: ["b.ts"],
      reasons: { "b.ts": plainReason },
    })
    check("a.ts")
    check("b.ts")
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Stage 2" }))
    await act(() => stageMany.mock.results[1]!.value as Promise<unknown>)

    const fallback = notifyWarning.mock.calls[0]![0] as Prose
    expect(proseText(fallback)).toBe("1 file staged. 1 file could not be staged, starting with b.ts.")
    expect(fallback).toContainEqual(chip("b.ts"))
    expect(proseText(fallback)).not.toContain(plainReason)
  })

  it("keeps the selection and releases busy state after a bulk request error", async () => {
    stageMany.mockRejectedValueOnce("offline")
    render(<ChangedFiles />)
    check("a.ts")

    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Stage 1" }))
    await act(async () => {
      await Promise.resolve()
    })

    expect(notifyError).toHaveBeenCalledWith("could not stage the files")
    expect(screen.getByLabelText("Select a.ts").getAttribute("aria-checked")).toBe(
      "true",
    )
    const button = selectionMenu().getByRole("menuitem", { name: "Stage 1" })
    expect(button.getAttribute("aria-busy")).toBe("false")
    expect(button.hasAttribute("disabled")).toBe(false)
  })

  it("handles 422 partial batch (x-dux-done: paths), 409 changed/paths, 422 all refused, and 413 too-large through the real git client", async () => {
    const realGit = await vi.importActual<typeof import("@/lib/git")>("@/lib/git")
    const prevStageMany = stageMany.getMockImplementation()
    const prevUnstageMany = unstageMany.getMockImplementation()
    stageMany.mockImplementation((id, paths) => realGit.git.stageMany(id, paths))
    unstageMany.mockImplementation((id, paths) => realGit.git.unstageMany(id, paths))

    const fetchStub = stubGitFetch()

    try {
      // 1) Partial batch: 422 refused with x-dux-done: paths -> warning once using dux's sentence with chips + reconcileChanges, never plain reasons or error/success.
      const partialSentence: Prose = [
        "Staged 1 file, but could not stage ",
        chip("b.ts"),
        ". Refresh the changes to see what remains.",
      ]
      fetchStub.mockResolvedValueOnce(
        new Response(
          JSON.stringify({
            error: "refused",
            message: proseText(partialSentence),
            segments: partialSentence,
            done: ["a.ts"],
            refused: ["b.ts"],
            reasons: { "b.ts": 'There is nothing in "b.ts/" to stage.' },
          }),
          {
            status: 422,
            headers: {
              "content-type": "application/json",
              "x-dux-reason": "refused",
              "x-dux-done": "paths",
            },
          },
        ),
      )
      render(<ChangedFiles />)
      check("a.ts")
      check("b.ts")
      fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Stage 2" }))
      await waitFor(() => expect(notifyWarning).toHaveBeenCalledTimes(1))
      const partialNotice = notifyWarning.mock.calls[0]![0] as Prose
      expect(partialNotice).toEqual(partialSentence)
      expect(partialNotice).toContainEqual(chip("b.ts"))
      expect(proseText(partialNotice)).not.toContain('There is nothing in "b.ts/"')
      expect(notifyError).not.toHaveBeenCalled()
      expect(notifySuccess).not.toHaveBeenCalled()
      expect(reconcileChanges).toHaveBeenCalledWith("s1", { force: false })

      // 2) Every path already left its section: 409 changed/paths -> info (not error) + reconcileChanges.
      notifyWarning.mockClear()
      notifyInfo.mockClear()
      reconcileChanges.mockClear()
      const stale: Prose = [
        "None of the 2 selected files are in this worktree's unstaged changes any more, starting with ",
        chip("a.ts"),
        ". Refresh the changes and try again.",
      ]
      fetchStub.mockResolvedValueOnce(
        duxAnswer(409, { "x-dux-reason": "changed", "x-dux-subject": "paths" }, stale),
      )
      check("a.ts")
      check("b.ts")
      fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Stage 2" }))
      await waitFor(() => expect(notifyInfo).toHaveBeenCalledTimes(1))
      expect(notifyInfo).toHaveBeenCalledWith(stale)
      expect(notifyError).not.toHaveBeenCalled()
      expect(reconcileChanges).toHaveBeenCalledWith("s1")

      // 3) Every path refused: 422 refused without x-dux-done -> dux's reason with chips once.
      notifyInfo.mockClear()
      notifyError.mockClear()
      const allRefused: Prose = ["There is nothing in ", chip("a.ts"), " to stage."]
      fetchStub.mockResolvedValueOnce(duxAnswer(422, { "x-dux-reason": "refused" }, allRefused))
      check("a.ts")
      fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Stage 1" }))
      await waitFor(() => expect(notifyError).toHaveBeenCalledTimes(1))
      expect(notifyError).toHaveBeenCalledWith(allRefused)

      // 4) Too many files at once: 413 too-large -> dux's sentence naming the limit.
      notifyError.mockClear()
      const tooLarge: Prose = [
        "2001 files were named, which is more than the 2000 one request may carry.",
      ]
      fetchStub.mockResolvedValueOnce(
        duxAnswer(413, { "x-dux-reason": "too-large", "x-dux-field": "paths" }, tooLarge),
      )
      fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Stage 1" }))
      await waitFor(() => expect(notifyError).toHaveBeenCalledTimes(1))
      expect(notifyError).toHaveBeenCalledWith(tooLarge)

      // 5) Partial unstage: 422 refused with x-dux-done: paths -> warning once using dux's chips + reconcileChanges.
      notifyWarning.mockClear()
      notifyError.mockClear()
      reconcileChanges.mockClear()
      const partialUnstage: Prose = [
        "Unstaged 1 file, but could not unstage ",
        chip("other.ts"),
        ". Refresh the changes to see what remains.",
      ]
      fetchStub.mockResolvedValueOnce(
        new Response(
          JSON.stringify({
            error: "refused",
            message: proseText(partialUnstage),
            segments: partialUnstage,
            done: ["staged.ts"],
            refused: ["other.ts"],
          }),
          {
            status: 422,
            headers: {
              "content-type": "application/json",
              "x-dux-reason": "refused",
              "x-dux-done": "paths",
            },
          },
        ),
      )
      check("staged.ts")
      fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Unstage 1" }))
      await waitFor(() => expect(notifyWarning).toHaveBeenCalledTimes(1))
      expect(notifyWarning.mock.calls[0]![0]).toEqual(partialUnstage)
      expect(notifyError).not.toHaveBeenCalled()
      expect(reconcileChanges).toHaveBeenCalledWith("s1", { force: false })
    } finally {
      if (prevStageMany) stageMany.mockImplementation(prevStageMany)
      if (prevUnstageMany) unstageMany.mockImplementation(prevUnstageMany)
    }
  })

  it("reconciles the pane after a batch that failed in git or whose answer never came", async () => {
    const realGit = await vi.importActual<typeof import("@/lib/git")>("@/lib/git")
    const prevStageMany = stageMany.getMockImplementation()
    const prevUnstageMany = unstageMany.getMockImplementation()
    stageMany.mockImplementation((id, paths) => realGit.git.stageMany(id, paths))
    unstageMany.mockImplementation((id, paths) => realGit.git.unstageMany(id, paths))

    const fetchStub = stubGitFetch()

    try {
      render(<ChangedFiles />)

      // 1) 500 failed in git: refreshes the pane so files git staged before failing show as staged.
      const gitFailed: Prose = ["Could not stage the files: git exited with status 128."]
      fetchStub.mockResolvedValueOnce(duxAnswer(500, { "x-dux-reason": "failed" }, gitFailed))
      check("a.ts")
      check("b.ts")
      fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Stage 2" }))
      await waitFor(() => expect(notifyError).toHaveBeenCalledTimes(1))
      expect(notifyError).toHaveBeenCalledWith(gitFailed)
      expect(reconcileChanges).toHaveBeenCalledWith("s1")

      // 2) 503 no-answer: server did not answer, so state is unknown and pane refreshes.
      notifyError.mockClear()
      reconcileChanges.mockClear()
      const noAnswer: Prose = ["dux's engine did not answer. Look at the changes before trying again."]
      fetchStub.mockResolvedValueOnce(duxAnswer(503, { "x-dux-reason": "no-answer" }, noAnswer))
      fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Stage 2" }))
      await waitFor(() => expect(notifyError).toHaveBeenCalledTimes(1))
      expect(notifyError).toHaveBeenCalledWith(noAnswer)
      expect(reconcileChanges).toHaveBeenCalledWith("s1")

      // 3) Network drop (answer never came): pane refreshes.
      notifyError.mockClear()
      reconcileChanges.mockClear()
      fetchStub.mockRejectedValueOnce(new TypeError("Failed to fetch"))
      check("staged.ts")
      fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Unstage 1" }))
      await waitFor(() => expect(notifyError).toHaveBeenCalledTimes(1))
      expect(reconcileChanges).toHaveBeenCalledWith("s1")
    } finally {
      vi.unstubAllGlobals()
      if (prevStageMany) stageMany.mockImplementation(prevStageMany)
      if (prevUnstageMany) unstageMany.mockImplementation(prevUnstageMany)
    }
  })

  it("handles single-file stage and unstage replies by kind with chips and refreshes on 409 changed/file", async () => {
    const realGit = await vi.importActual<typeof import("@/lib/git")>("@/lib/git")
    const prevStageOne = stageOne.getMockImplementation()
    stageOne.mockImplementation((id, path) => realGit.git.stage(id, path))

    const fetchStub = stubGitFetch()

    try {
      render(<ChangedFiles />)

      async function clickRowAction(path: string, actionLabel: "Stage" | "Unstage") {
        fireEvent.click(screen.getByLabelText(`Actions for ${path}`))
        const menu = within(await screen.findByRole("menu"))
        fireEvent.click(menu.getByRole("menuitem", { name: actionLabel }))
      }

      // 1) 409 changed/file on stage -> info once with chip + reconcileChanges.
      const notChanged: Prose = [
        "File ",
        chip("a.ts"),
        " is not changed in this working copy any more. Refresh the changes and try again.",
      ]
      fetchStub.mockResolvedValueOnce(
        duxAnswer(409, { "x-dux-reason": "changed", "x-dux-subject": "file" }, notChanged),
      )
      await clickRowAction("a.ts", "Stage")
      await waitFor(() => expect(notifyInfo).toHaveBeenCalledTimes(1))
      expect(notifyInfo).toHaveBeenCalledWith(notChanged)
      expect(notifyError).not.toHaveBeenCalled()
      expect(reconcileChanges).toHaveBeenCalledWith("s1")

      // 2) 409 in-the-way with Retry-After on stage -> warning once with chip.
      notifyInfo.mockClear()
      notifyWarning.mockClear()
      reconcileChanges.mockClear()
      const locked: Prose = [
        "Could not stage the file. Git's lock ",
        chip(".git/index.lock"),
        " is held by another git process. Try again in a moment.",
      ]
      fetchStub.mockResolvedValueOnce(
        duxAnswer(409, { "x-dux-reason": "in-the-way", "retry-after": "2" }, locked),
      )
      await clickRowAction("a.ts", "Stage")
      await waitFor(() => expect(notifyWarning).toHaveBeenCalledTimes(1))
      expect(notifyWarning).toHaveBeenCalledWith(locked)
      expect(notifyError).not.toHaveBeenCalled()

      // 3) 422 refused on stage -> error once with chip.
      notifyWarning.mockClear()
      notifyError.mockClear()
      const refused: Prose = ["There is nothing in ", chip("a.ts"), " to stage."]
      fetchStub.mockResolvedValueOnce(duxAnswer(422, { "x-dux-reason": "refused" }, refused))
      await clickRowAction("a.ts", "Stage")
      await waitFor(() => expect(notifyError).toHaveBeenCalledTimes(1))
      expect(notifyError).toHaveBeenCalledWith(refused)

      // 4) 400 invalid (field: path) on unstage -> error once with chip.
      notifyError.mockClear()
      const invalid: Prose = [
        "Cannot unstage ",
        chip("staged.ts"),
        " because it is not a plain path inside this working copy.",
      ]
      fetchStub.mockResolvedValueOnce(
        duxAnswer(400, { "x-dux-reason": "invalid", "x-dux-field": "path" }, invalid),
      )
      await clickRowAction("staged.ts", "Unstage")
      await waitFor(() => expect(notifyError).toHaveBeenCalledTimes(1))
      expect(notifyError).toHaveBeenCalledWith(invalid)

      // 5) 500 failed on unstage -> error once with dux's sentence.
      notifyError.mockClear()
      const failed = "Could not unstage the file. git reset failed. Fix the error and try again."
      fetchStub.mockResolvedValueOnce(
        new Response(JSON.stringify({ error: "failed", message: failed }), {
          status: 500,
          headers: { "content-type": "application/json", "x-dux-reason": "failed" },
        }),
      )
      await clickRowAction("staged.ts", "Unstage")
      await waitFor(() => expect(notifyError).toHaveBeenCalledTimes(1))
      expect(notifyError).toHaveBeenCalledWith(failed)
    } finally {
      if (prevStageOne) stageOne.mockImplementation(prevStageOne)
    }
  })
})

describe("the changes pane's selection on a touch screen", () => {
  beforeEach(() => {
    mockState = withFiles([], [["a.ts", "M"], ["b.ts", "??"]])
  })

  // A finger cannot hover, so the slot itself is the tap target. jsdom has no
  // geometry, so this exercises the checkbox by its label; that the halo
  // actually fills the slot is a measurement, pinned by class below and proven
  // in the preview container.
  it("ticks the row when the slot's checkbox is activated", () => {
    render(<ChangedFiles />)
    const box = screen.getByLabelText("Select a.ts")
    expect(box.getAttribute("aria-checked")).toBe("false")

    fireEvent.click(box)

    expect(selectionMenu().getByRole("menuitem", { name: "Stage 1" })).toBeTruthy()
  })

  // A tap anywhere in the slot lands on the checkbox halo and bubbles to the
  // slot wrapper, which is what has to stop it: this dispatches on the wrapper
  // itself so the stopPropagation is what is being exercised.
  it("never opens the diff when the slot itself is tapped", () => {
    render(<ChangedFiles />)
    const slot = screen.getByLabelText("Select a.ts").parentElement!
    fireEvent.click(slot)
    expect(openEditor).not.toHaveBeenCalled()
  })

  // The 40px floor on BOTH axes, carried by the checkbox halo rather than by
  // the slot's layout box: the slot keeps the desktop's 20px column, so the
  // path and the section heading line up with the marker as they do on a
  // mouse, and the halo reaches left across the list's empty gutter toward the
  // pane edge and right to where the path starts. Class pins: the geometry
  // they stand for is measured in the preview container.
  it("gives coarse pointers a 40px halo without widening the slot or a React media subscription", () => {
    render(<ChangedFiles />)
    const box = screen.getByLabelText("Select a.ts")
    expect(box.parentElement!.className).toContain("w-5")
    expect(box.parentElement!.className).toContain("pointer-coarse:h-10")
    expect(box.parentElement!.className).not.toContain("pointer-coarse:size-10")
    expect(box.className).toContain("pointer-coarse:after:-inset-y-[13px]")
    expect(box.className).toContain("pointer-coarse:after:-left-[15px]")
    expect(box.className).toContain("pointer-coarse:after:-right-[11px]")
    expect(box.className).toContain("pointer-coarse:after:block")
    // The halo stops short of the pane divider's grab zone, which reaches
    // into the list's gutter and wins a tap there, so touch rows and the
    // section heading both sit 8px further in, keeping them lined up.
    const row = box.closest('[role="row"]') as HTMLElement
    expect(row.className).toContain("pointer-coarse:[--row-pad:--spacing(3)]")
    const heading = screen.getByText("Unstaged").closest("button") as HTMLElement
    expect(heading.className).toContain("pointer-coarse:pl-3")
  })

  // The row's ⋯ answers the same question the slot above answers, and used to
  // answer it with the viewport-width breakpoint instead of the pointer, so a
  // landscape tablet had no way to any row's actions at all. The marker/
  // checkbox swap is a separate mechanism with its own coarse rule (above) and
  // is deliberately untouched by this.
  // A tablet at desktop width with a finger gets the 40px floor, as does a
  // phone's ⋯; a phone's heading is a row, 44px as the tree's rows are.
  it("gives the row's ⋯, the headings and the filter the touch floor", () => {
    render(<ChangedFiles />)
    const classes = (el: Element) => el.className.split(/\s+/)
    const ellipsis = classes(screen.getByLabelText("Actions for a.ts"))
    expect(ellipsis).toContain("pointer-coarse:size-10")
    expect(ellipsis).toContain("max-md:size-10")
    const heading = classes(screen.getByText("Unstaged").closest("button")!)
    expect(heading).toContain("pointer-coarse:min-h-10")
    expect(heading).toContain("max-md:pointer-coarse:min-h-11")
    const filter = classes(screen.getByLabelText("Filter changed files").parentElement!)
    expect(filter).toContain("pointer-coarse:min-h-10")
    expect(filter).toContain("max-md:min-h-10")
  })

  it("always reveals the row's ⋯ where the pointer is coarse", () => {
    render(<ChangedFiles />)
    const wrapper = screen
      .getByLabelText("Actions for a.ts")
      .closest("div") as HTMLElement
    expect(wrapper.className).toContain("pointer-coarse:max-w-none")
    expect(wrapper.className).toContain("pointer-coarse:opacity-100")
    // A mouse still gets the collapsed slot and the hover reveal, plus the
    // two states that hold it open: the menu, and an action in flight.
    expect(wrapper.className).toContain(HOVER_REVEAL)
    expect(wrapper.className).toContain("has-[[aria-busy=true]]:max-w-(--reveal-cap)")
  })

  // jsdom has no layout, so it cannot show which figures fit. A browser check
  // must confirm, at any pane width and row depth under both pointers, that
  // each figure is either whole beside its name or gone from the row, never
  // cut short or running under the ⋯, the Retry control or past the row; and
  // that the heading's count badge is whole. What jsdom can pin is that each
  // figure is one unbroken piece a screen reader hears whole, that nothing
  // between it and the row ellipsizes it, and that the line it shares with
  // the name wraps and clips instead of overflowing.
  it("keeps a row's figures whole or off the line, never clipped, while a heading's recap truncates", () => {
    const label =
      "12 files, 2 nested repositories and 1 worktree of this repository · 1 nested repository not staged"
    mockState = {
      selectedSessionId: "s1",
      changes: {
        ...loadedChanges(),
        staged: [
          {
            path: "vendor",
            status: "A",
            additions: 0,
            deletions: 0,
            binary: false,
            kind: "directory",
            file_count: 12,
            nested_repositories: 2,
            linked_worktrees: 1,
            nested_repositories_not_staged: 1,
          },
        ],
        unstaged: [
          { path: "a.ts", status: "M", additions: 40, deletions: 3, binary: false },
        ],
      },
    } as unknown as DuxState
    render(<ChangedFiles />)
    const folderFigure = screen.getByText(label)
    const fileRow = screen.getByLabelText("Actions for a.ts").closest('[role="row"]') as HTMLElement
    const countsFigure = within(fileRow).getByText("+40").parentElement!
    expect(countsFigure.textContent).toBe("+40 −3")
    for (const [figure, name] of [
      [folderFigure, "vendor/"],
      [countsFigure, "a.ts"],
    ] as const) {
      const row = figure.closest('[role="row"]')!
      for (let el: Element | null = figure; el && el !== row; el = el.parentElement) {
        expect(el.className).not.toMatch(/\b(truncate|text-ellipsis|sr-only)\b/)
        expect(el.getAttribute("aria-hidden")).toBeNull()
      }
      expect(figure.className.split(/\s+/)).toEqual(
        expect.arrayContaining(["shrink-0", "whitespace-nowrap"]),
      )
      const line = figure.parentElement!
      expect(line.textContent).toContain(name)
      expect(line.className.split(/\s+/)).toEqual(
        expect.arrayContaining(["flex-wrap", "overflow-hidden", "h-5"]),
      )
    }
  })

  // Tab onto "Actions for <file>" (or onto its row) with the mouse elsewhere
  // and a browser must paint the ⋯ with its whole ring, not hold focus
  // with nothing drawn. The row is the reveal group, so its own roving focus
  // counts, and a mouse click (no :focus-visible) reveals nothing new.
  it("reveals the row's ⋯ while the row or the ⋯ holds keyboard focus", () => {
    render(<ChangedFiles />)
    const trigger = screen.getByLabelText("Actions for a.ts")
    const wrapper = trigger.closest("div") as HTMLElement
    expect(wrapper.className).toContain(HOVER_REVEAL)
    expect(wrapper.className).not.toMatch(/focus-within/)
    expect(trigger.closest('[role="row"]')!.classList).toContain(REVEAL_ROW)
  })
})

describe("the bulk bar's Select all toggle", () => {
  beforeEach(() => {
    mockState = withFiles(
      [["staged.ts", "M"]],
      [["a.ts", "M"], ["b.ts", "??"]],
    )
  })

  // The universe is every row the filter shows, across BOTH sections, never one
  // section at a time.
  it("reads Select all while a visible row is unchecked, and checks every section", () => {
    render(<ChangedFiles />)
    check("a.ts")

    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Select all" }))

    expect(selectionMenu().getByRole("menuitem", { name: "Stage 2" })).toBeTruthy()
    expect(selectionMenu().getByRole("menuitem", { name: "Unstage 1" })).toBeTruthy()
  })

  it("flips to Select none once every visible row is checked, and unchecks them", () => {
    render(<ChangedFiles />)
    check("a.ts")
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Select all" }))

    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Select none" }))

    expect(
      screen.queryByRole("toolbar", { name: "Actions for the selected files" }),
    ).toBeNull()
  })

  it("checks only the rows the filter shows", () => {
    render(<ChangedFiles />)
    check("staged.ts")
    fireEvent.change(screen.getByLabelText("Filter changed files"), {
      target: { value: "a.ts" },
    })
    expect(screen.getByText("a.ts").tagName).toBe("MARK")

    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Select all" }))

    expect(selectionMenu().getByRole("menuitem", { name: "Stage 1" })).toBeTruthy()
  })

  it("changes visible rows across sections without touching hidden rows", () => {
    mockState = withFiles(
      [["visible-staged.ts", "M"], ["hidden-staged.ts", "M"]],
      [["visible-unstaged.ts", "M"], ["hidden-unstaged.ts", "M"]],
    )
    render(<ChangedFiles />)
    check("hidden-staged.ts")
    fireEvent.change(screen.getByLabelText("Filter changed files"), {
      target: { value: "visible" },
    })

    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Select all" }))
    fireEvent.change(screen.getByLabelText("Filter changed files"), {
      target: { value: "" },
    })

    expect(
      screen.getByLabelText("Select visible-staged.ts").getAttribute("aria-checked"),
    ).toBe("true")
    expect(
      screen.getByLabelText("Select visible-unstaged.ts").getAttribute("aria-checked"),
    ).toBe("true")
    expect(
      screen.getByLabelText("Select hidden-staged.ts").getAttribute("aria-checked"),
    ).toBe("true")
    expect(
      screen.getByLabelText("Select hidden-unstaged.ts").getAttribute("aria-checked"),
    ).toBe("false")
  })

  // Select none acts on what is on screen, so a checked row the filter hides
  // stays checked: the bar stays up and the label flips back.
  it("leaves a hidden checked row alone and flips the label back", () => {
    render(<ChangedFiles />)
    check("a.ts")
    check("b.ts")
    fireEvent.change(screen.getByLabelText("Filter changed files"), {
      target: { value: "a.ts" },
    })

    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Select none" }))

    expect(selectionMenu().getByRole("menuitem", { name: "Stage 1" })).toBeTruthy()
    expect(selectionMenu().getByRole("menuitem", { name: "Select all" })).toBeTruthy()
  })

  // Clear is not the same control: it empties the WHOLE selection, including
  // the rows the filter hides.
  it("keeps Clear emptying rows the filter hides, unlike Select none", () => {
    render(<ChangedFiles />)
    check("a.ts")
    check("b.ts")
    fireEvent.change(screen.getByLabelText("Filter changed files"), {
      target: { value: "a.ts" },
    })

    fireEvent.click(screen.getByRole("button", { name: "Clear selection" }))

    expect(
      screen.queryByRole("toolbar", { name: "Actions for the selected files" }),
    ).toBeNull()
  })

  // Nothing on screen to select: the toggle would be a lie about an empty
  // universe, so it is absent rather than disabled.
  it("renders no toggle when the filter hides every row", () => {
    render(<ChangedFiles />)
    check("a.ts")
    fireEvent.change(screen.getByLabelText("Filter changed files"), {
      target: { value: "no-such-file" },
    })

    expect(selectionMenu().queryByRole("menuitem", { name: /^Select (all|none)$/ })).toBeNull()
    expect(screen.getByRole("button", { name: "Clear selection" })).toBeTruthy()
  })

  // It matches the checkboxes, not the verbs: ticking stays possible while a
  // verb is in flight, the same way the row checkboxes do.
  it("stays enabled while a verb is in flight", () => {
    stageMany.mockImplementationOnce(
      () => new Promise<{ done: string[]; refused: string[] }>(() => {}),
    )
    render(<ChangedFiles />)
    check("a.ts")
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Stage 1" }))

    expect(
      selectionMenu().getByRole("menuitem", { name: "Select all" }).hasAttribute("aria-disabled"),
    ).toBe(false)
  })

  // The section headings lost their checkboxes: the bar is the one place a
  // whole-list selection is made.
  it("leaves no checkbox on a section heading", () => {
    render(<ChangedFiles />)
    expect(screen.queryByLabelText("Select all staged files")).toBeNull()
    expect(screen.queryByLabelText("Select all unstaged files")).toBeNull()
  })
})

describe("the multi-file discard confirm", () => {
  beforeEach(() => {
    mockState = withFiles([], [["a.ts", "M"], ["gone.ts", "??"]])
  })

  it("names the count and both outcomes, and defaults to Cancel", async () => {
    render(<ChangedFiles />)
    check("a.ts")
    check("gone.ts")
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Discard 2…" }))

    const dialog = within(screen.getByRole("dialog"))
    expect(dialog.getByText(/2 files/)).toBeTruthy()
    expect(dialog.getByText(/1 untracked/)).toBeTruthy()
    expect(dialog.getByText(/1 .*restored/)).toBeTruthy()
    const cancel = dialog.getByRole("button", { name: "Cancel" })
    await waitFor(() => expect(document.activeElement).toBe(cancel))
  })

  it("discards the live intersection and reports it once", async () => {
    render(<ChangedFiles />)
    check("a.ts")
    check("gone.ts")
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Discard 2…" }))
    fireEvent.click(
      within(screen.getByRole("dialog")).getByRole("button", {
        name: "Discard",
      }),
    )
    await act(() => discardMany.mock.results[0]!.value as Promise<unknown>)

    expect(discardMany).toHaveBeenCalledWith("s1", ["a.ts", "gone.ts"], {})
    expect(notifySuccess).toHaveBeenCalledTimes(1)
  })

  // The dialog's copy and its target both come from the live unstaged list, so
  // a file that leaves the list while the dialog is open is not discarded.
  it("acts on the survivors when a checked path leaves the list", async () => {
    render(<ChangedFiles />)
    check("a.ts")
    check("gone.ts")
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Discard 2…" }))

    mockState = withFiles([], [["a.ts", "M"]])
    publishMockState()

    // The one survivor is named the way the row's own menu names it.
    const dialog = screen.getByRole("dialog")
    const text = (dialog.textContent ?? "").replace(/\s+/g, " ")
    expect(text).toContain("Discard changes to a.ts?")
    expect(text).toContain("All changes to a.ts will be restored to its last committed state.")
    fireEvent.click(within(dialog).getByRole("button", { name: "Discard" }))
    await act(() => discardMany.mock.results[0]!.value as Promise<unknown>)

    expect(discardMany).toHaveBeenCalledWith("s1", ["a.ts"], {})
  })

  it("closes itself once every checked path has left the list", async () => {
    render(<ChangedFiles />)
    check("a.ts")
    check("gone.ts")
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Discard 2…" }))
    expect(screen.getByRole("dialog")).toBeTruthy()

    mockState = withFiles([["a.ts", "M"], ["gone.ts", "??"]], [])
    await act(async () => {
      publishMockState()
    })

    expect(screen.queryByRole("dialog")).toBeNull()
  })

  // The list it was asked about is gone from under it: confirming would only
  // hit a refused write. It closes, and stays closed when the list returns.
  it("closes itself when the working copy goes away while it is open", async () => {
    render(<ChangedFiles />)
    check("a.ts")
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Discard 1…" }))
    expect(screen.getByRole("dialog")).toBeTruthy()

    const listed = withFiles([], [["a.ts", "M"], ["gone.ts", "??"]])
    mockState = {
      ...listed,
      spine: {
        projects: [],
        terminals: [],
        sessions: [
          {
            id: "s1",
            slot_tab_id: "s1",
            title: "s1",
            provider: "claude",
            status: "active",
            tabs: [],
            workspace: {
              kind: "managed",
              project_id: "p1",
              branch_name: "b",
              initial_branch: "b",
              branch_provenance: "created",
              source_branch: "main",
              worktree_path: "/wt",
              worktree_missing: true,
              quiet_reason: "The working copy at /wt no longer exists on disk.",
            },
          },
        ],
      },
    } as unknown as DuxState
    await act(async () => {
      publishMockState()
    })
    // Closed: the popup may linger for its exit transition, so wait it out.
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull())

    mockState = listed
    await act(async () => {
      publishMockState()
    })
    expect(screen.queryByRole("dialog")).toBeNull()
    expect(discardMany).not.toHaveBeenCalled()
  })

  it("closes itself when the listing goes back to loading", async () => {
    render(<ChangedFiles />)
    check("a.ts")
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Discard 1…" }))
    expect(screen.getByRole("dialog")).toBeTruthy()

    mockState = {
      ...mockState,
      changes: { ...mockState.changes, phase: "loading" },
    } as unknown as DuxState
    await act(async () => {
      publishMockState()
    })
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull())
  })

  it("reports an error notice once when some files were discarded and another was refused", async () => {
    discardMany.mockResolvedValueOnce({
      done: ["a.ts"],
      failed: [{ path: "gone.ts", message: "unstage it first" }],
    })
    render(<ChangedFiles />)
    check("a.ts")
    check("gone.ts")
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Discard 2…" }))
    fireEvent.click(
      within(screen.getByRole("dialog")).getByRole("button", {
        name: "Discard",
      }),
    )
    await act(() => discardMany.mock.results[0]!.value as Promise<unknown>)

    expect(notifyError).toHaveBeenCalledTimes(1)
    expect(proseText(notifyError.mock.calls[0]![0] as Prose)).toContain(
      "1 file could not be discarded. gone.ts: unstage it first.",
    )
    expect(notifySuccess).not.toHaveBeenCalled()
    expect(notifyWarning).not.toHaveBeenCalled()
  })

  it("keeps the dialog open with the refusal when nothing at all was discarded", async () => {
    discardMany.mockResolvedValueOnce({
      done: [],
      failed: [
        { path: "a.ts", message: "unstage it first" },
        { path: "gone.ts", message: "unstage it first" },
      ],
    })
    render(<ChangedFiles />)
    check("a.ts")
    check("gone.ts")
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Discard 2…" }))
    const dialog = screen.getByRole("dialog")
    fireEvent.click(
      within(dialog).getByRole("button", {
        name: "Discard",
      }),
    )
    await act(() => discardMany.mock.results[0]!.value as Promise<unknown>)

    expect(within(dialog).getByRole("alert").textContent).toBe(
      "2 files could not be discarded. a.ts and gone.ts: unstage it first.",
    )
    expect(notifyError).not.toHaveBeenCalled()
    expect(notifySuccess).not.toHaveBeenCalled()
    expect(notifyWarning).not.toHaveBeenCalled()
    expect(screen.getByLabelText("Select a.ts").getAttribute("aria-checked")).toBe("true")
    expect(screen.getByLabelText("Select gone.ts").getAttribute("aria-checked")).toBe("true")
  })

  it("keeps the bulk discard confirmation open until dux answers, shows 423 and other refusals with chips inside the dialog, and closes only when discarded", async () => {
    const realGit = await vi.importActual<typeof import("@/lib/git")>("@/lib/git")
    const prevDiscardMany = discardMany.getMockImplementation()
    discardMany.mockImplementation((id, paths, confirmations) =>
      realGit.git.discardMany(id, paths, confirmations as never),
    )

    const fetchStub = stubGitFetch()

    try {
      render(<ChangedFiles />)
      check("a.ts")
      check("gone.ts")
      fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Discard 2…" }))
      const dialog = screen.getByRole("dialog")
      const confirmBtn = within(dialog).getByRole("button", { name: "Discard" })

      // 1) Hold the first answer: confirmation stays open and Confirm is busy.
      let releaseDriven: (resp: Response) => void = () => {}
      fetchStub.mockImplementationOnce(
        () =>
          new Promise<Response>((resolve) => {
            releaseDriven = resolve
          }),
      )
      fireEvent.click(confirmBtn)
      await waitFor(() => expect(confirmBtn.getAttribute("aria-busy")).toBe("true"))
      expect(screen.getByRole("dialog")).toBeTruthy()

      // 423 driven refusal with chips: dialog stays open showing dux's sentence and chip,
      // nothing is toasted, and neither row is unchecked or removed from the list.
      const driven: Prose = [
        "This agent is being driven from ",
        chip("Firefox on Linux"),
        " right now.",
      ]
      releaseDriven(duxAnswer(423, { "x-dux-reason": "driven" }, driven))
      expect(await within(dialog).findByText(/is being driven from/)).toBeTruthy()
      expect(
        within(dialog)
          .getAllByText("Firefox on Linux")
          .some((el) => el.closest("code") !== null),
      ).toBe(true)
      expect(notifyError).not.toHaveBeenCalled()
      expect(notifyWarning).not.toHaveBeenCalled()
      expect(notifySuccess).not.toHaveBeenCalled()
      expect(screen.getByLabelText("Select a.ts").getAttribute("aria-checked")).toBe("true")
      expect(screen.getByLabelText("Select gone.ts").getAttribute("aria-checked")).toBe("true")

      // 2) Another refusal (422 refused with chips): dialog stays open showing dux's sentence and chip.
      const refused: Prose = ["Unstage ", chip("a.ts"), " before discarding it."]
      fetchStub.mockResolvedValueOnce(duxAnswer(422, { "x-dux-reason": "refused" }, refused))
      fetchStub.mockResolvedValueOnce(
        duxAnswer(422, { "x-dux-reason": "refused" }, ["Unstage ", chip("gone.ts"), " before discarding it."]),
      )
      fireEvent.click(confirmBtn)
      expect(await within(dialog).findByText(/before discarding it\./)).toBeTruthy()
      expect(
        within(dialog)
          .getAllByText("a.ts")
          .some((el) => el.closest("code") !== null),
      ).toBe(true)
      expect(notifyError).not.toHaveBeenCalled()
      expect(screen.getByLabelText("Select a.ts").getAttribute("aria-checked")).toBe("true")
      expect(screen.getByLabelText("Select gone.ts").getAttribute("aria-checked")).toBe("true")

      // 3) Success: dialog closes and confirms once.
      fetchStub.mockResolvedValueOnce(
        new Response(JSON.stringify({}), { status: 200, headers: { "content-type": "application/json" } }),
      )
      fetchStub.mockResolvedValueOnce(
        new Response(JSON.stringify({}), { status: 200, headers: { "content-type": "application/json" } }),
      )
      fireEvent.click(confirmBtn)
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull())
      expect(notifySuccess).toHaveBeenCalledTimes(1)
    } finally {
      vi.unstubAllGlobals()
      if (prevDiscardMany) discardMany.mockImplementation(prevDiscardMany)
    }
  })

  it("warns and reconciles on unanswered multi-file discard, tells gone files as gone, and lists distinct reasons once", async () => {
    const realGit = await vi.importActual<typeof import("@/lib/git")>("@/lib/git")
    const prevDiscardMany = discardMany.getMockImplementation()
    discardMany.mockImplementation((id, paths, confirmations) =>
      realGit.git.discardMany(id, paths, confirmations as never),
    )

    const fetchStub = stubGitFetch()

    try {
      mockState = withFiles([], [["a.ts", "M"], ["b.ts", "M"], ["c.ts", "M"]])
      render(<ChangedFiles />)
      check("a.ts")
      check("b.ts")
      check("c.ts")
      fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Discard 3…" }))
      const dialog = screen.getByRole("dialog")
      const confirmBtn = within(dialog).getByRole("button", { name: "Discard" })

      // 1) No answer on all requests: warning box (not red), says not known + look before trying again, reconciles.
      let rejectFirst: (e: unknown) => void = () => {}
      fetchStub
        .mockImplementationOnce(() => new Promise<Response>((_, reject) => (rejectFirst = reject)))
        .mockRejectedValueOnce(new TypeError("Failed to fetch"))
        .mockRejectedValueOnce(new TypeError("Failed to fetch"))
      fireEvent.click(confirmBtn)
      await waitFor(() => expect(confirmBtn.getAttribute("aria-busy")).toBe("true"))
      rejectFirst(new TypeError("Failed to fetch"))

      const unsureText =
        "dux did not answer for 3 files (a.ts, b.ts and c.ts), so it is not known whether they were discarded. Look before trying again."
      const warningAlert = await within(dialog).findByRole("alert")
      expect(warningAlert.textContent).toBe(unsureText)
      expect(warningAlert.className).toContain("border-dux-warning")
      expect(warningAlert.className).not.toContain("border-destructive")
      expect(within(dialog).queryByText("Try again in a moment")).toBeNull()
      expect(reconcileChanges).toHaveBeenCalledWith("s1")
      expect(notifyError).not.toHaveBeenCalled()
      expect(notifyWarning).not.toHaveBeenCalled()

      // 2) Three files fail with two distinct reasons: says how many and shows each distinct reason once with chips and file names.
      reconcileChanges.mockClear()
      const unstageA: Prose = ["Unstage ", chip("a.ts"), " before discarding it."]
      const lockHeld: Prose = [
        "Git's lock ",
        chip(".git/index.lock"),
        " is held by another git process.",
      ]
      fetchStub
        .mockResolvedValueOnce(duxAnswer(422, { "x-dux-reason": "refused" }, unstageA))
        .mockResolvedValueOnce(
          duxAnswer(409, { "x-dux-reason": "in-the-way", "retry-after": "2" }, lockHeld),
        )
        .mockResolvedValueOnce(
          duxAnswer(409, { "x-dux-reason": "in-the-way", "retry-after": "2" }, lockHeld),
        )
      fireEvent.click(confirmBtn)
      await waitFor(() =>
        expect(within(dialog).getByRole("alert").textContent).toBe(
          "3 files could not be discarded. a.ts: Unstage a.ts before discarding it. b.ts and c.ts: Git's lock .git/index.lock is held by another git process.",
        ),
      )
      const refusalAlert = within(dialog).getByRole("alert")
      expect(refusalAlert.className).toContain("border-dux-warning")
      expect(
        within(refusalAlert)
          .getAllByText("a.ts")
          .some((el) => el.closest("code") !== null),
      ).toBe(true)
      expect(
        within(refusalAlert)
          .getAllByText(".git/index.lock")
          .filter((el) => el.closest("code") !== null),
      ).toHaveLength(1)
      expect(screen.getByRole("dialog")).toBeTruthy()

      // 3) Every file is gone (404 unknown/file): closes dialog, succeeds with gone group + chips, reconciles.
      reconcileChanges.mockClear()
      fetchStub
        .mockResolvedValueOnce(
          duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "file" }, ["Not found."]),
        )
        .mockResolvedValueOnce(
          duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "file" }, ["Not found."]),
        )
        .mockResolvedValueOnce(
          duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "file" }, ["Not found."]),
        )
      fireEvent.click(confirmBtn)
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull())
      expect(reconcileChanges).toHaveBeenCalledWith("s1")
      expect(notifyError).not.toHaveBeenCalled()
      expect(notifyWarning).not.toHaveBeenCalled()
      expect(notifySuccess).toHaveBeenCalledTimes(1)
      const goneNotice = notifySuccess.mock.calls[0]![0] as Prose
      expect(proseText(goneNotice)).toBe("3 files were no longer there: a.ts, b.ts and c.ts.")
      expect(goneNotice).toContainEqual(chip("a.ts"))
      expect(goneNotice).toContainEqual(chip("b.ts"))
      expect(goneNotice).toContainEqual(chip("c.ts"))
    } finally {
      vi.unstubAllGlobals()
      if (prevDiscardMany) discardMany.mockImplementation(prevDiscardMany)
    }
  })

  describe("multi-file discard groups and mixes for a git folder", () => {
    const okResponse = () =>
      new Response(JSON.stringify({}), {
        status: 200,
        headers: { "content-type": "application/json" },
      })
    const goneFile = (path: string) =>
      duxAnswer(409, { "x-dux-reason": "changed", "x-dux-subject": "file" }, [
        "File ",
        chip(path),
        " is not changed in this working copy any more.",
      ])
    const unstageRefusal = (path: string) =>
      duxAnswer(422, { "x-dux-reason": "refused" }, [
        "Unstage ",
        chip(path),
        " before discarding it.",
      ])
    const lockRefusal = () =>
      duxAnswer(409, { "x-dux-reason": "in-the-way", "retry-after": "2" }, [
        "Git's lock ",
        chip(".git/index.lock"),
        " is held by another git process.",
      ])
    const failedResponse = () =>
      duxAnswer(500, { "x-dux-reason": "failed" }, ["git failed to restore the file."])
    const drivenResponse = () =>
      duxAnswer(423, { "x-dux-reason": "driven" }, [
        "This agent is being driven from ",
        chip("Firefox on Linux"),
        " right now.",
      ])

    async function runThreeFileDiscard(
      answers: readonly (() => Promise<Response>)[],
    ) {
      const realGit = await vi.importActual<typeof import("@/lib/git")>("@/lib/git")
      const prevDiscardMany = discardMany.getMockImplementation()
      discardMany.mockImplementation((id, paths, confirmations) =>
        realGit.git.discardMany(id, paths, confirmations as never),
      )
      const prevFetch = globalThis.fetch
      let releaseFirst: (run: () => void) => void = () => {}
      let call = 0
      const fetchStub = vi.fn((input: unknown) => {
        if (!String(input).startsWith("/api/v1/sessions/s1/git/discard")) {
          return Promise.reject(new Error("offline test"))
        }
        const next = answers[call++]
        if (!next) throw new Error(`unexpected fetch call ${call}`)
        if (call === 1) {
          return new Promise<Response>((resolve, reject) => {
            releaseFirst = (fn) => {
              fn()
              next().then(resolve, reject)
            }
          })
        }
        return next()
      })
      vi.stubGlobal("fetch", fetchStub)
      reconcileChanges.mockClear()
      notifySuccess.mockClear()
      notifyWarning.mockClear()
      notifyError.mockClear()

      mockState = withFiles([], [["a.ts", "M"], ["b.ts", "M"], ["c.ts", "M"]])
      render(<ChangedFiles />)
      check("a.ts")
      check("b.ts")
      check("c.ts")
      fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Discard 3…" }))
      const dialog = screen.getByRole("dialog")
      const confirmBtn = within(dialog).getByRole("button", { name: "Discard" })
      fireEvent.click(confirmBtn)
      await waitFor(() => expect(confirmBtn.getAttribute("aria-busy")).toBe("true"))
      releaseFirst(() => {})

      return {
        dialog,
        fetchStub,
        cleanupMock: () => {
          vi.stubGlobal("fetch", prevFetch)
          if (prevDiscardMany) discardMany.mockImplementation(prevDiscardMany)
        },
      }
    }

    const checked = (path: string) =>
      screen.getByLabelText(`Select ${path}`).getAttribute("aria-checked") === "true"

    it("handles all discarded alone", async () => {
      const run = await runThreeFileDiscard([
        () => Promise.resolve(okResponse()),
        () => Promise.resolve(okResponse()),
        () => Promise.resolve(okResponse()),
      ])
      try {
        await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull())
        expect(notifySuccess).toHaveBeenCalledTimes(1)
        expect(notifyWarning).not.toHaveBeenCalled()
        expect(notifyError).not.toHaveBeenCalled()
        expect(proseText(notifySuccess.mock.calls[0]![0] as Prose)).toBe(
          "Discarded the changes to 3 files.",
        )
        expect([checked("a.ts"), checked("b.ts"), checked("c.ts")]).toEqual([false, false, false])
        expect(reconcileChanges).toHaveBeenCalledWith("s1")
      } finally {
        run.cleanupMock()
      }
    })

    it("handles all refused alone (non-retryable error and retryable warning)", async () => {
      const run = await runThreeFileDiscard([
        () => Promise.resolve(unstageRefusal("a.ts")),
        () => Promise.resolve(failedResponse()),
        () => Promise.resolve(failedResponse()),
      ])
      try {
        const alert = await within(run.dialog).findByRole("alert")
        expect(screen.getByRole("dialog")).toBeTruthy()
        expect(alert.textContent).toBe(
          "3 files could not be discarded. a.ts: Unstage a.ts before discarding it. b.ts and c.ts: git failed to restore the file.",
        )
        expect(alert.className).not.toContain("border-dux-warning")
        expect(notifySuccess).not.toHaveBeenCalled()
        expect(notifyWarning).not.toHaveBeenCalled()
        expect(notifyError).not.toHaveBeenCalled()
        expect([checked("a.ts"), checked("b.ts"), checked("c.ts")]).toEqual([true, true, true])
        expect(reconcileChanges).toHaveBeenCalledWith("s1")
      } finally {
        run.cleanupMock()
      }
      cleanup()

      const retryableRun = await runThreeFileDiscard([
        () => Promise.resolve(lockRefusal()),
        () => Promise.resolve(lockRefusal()),
        () => Promise.resolve(lockRefusal()),
      ])
      try {
        const alert = await within(retryableRun.dialog).findByRole("alert")
        expect(screen.getByRole("dialog")).toBeTruthy()
        expect(alert.className).toContain("border-dux-warning")
        expect(within(alert).getByText("Try again in a moment")).toBeTruthy()
        expect(alert.textContent).toContain(
          "3 files could not be discarded. a.ts, b.ts and c.ts: Git's lock .git/index.lock is held by another git process.",
        )
        expect([checked("a.ts"), checked("b.ts"), checked("c.ts")]).toEqual([true, true, true])
        expect(reconcileChanges).toHaveBeenCalledWith("s1")
      } finally {
        retryableRun.cleanupMock()
      }
    })

    it("handles all gone alone", async () => {
      const run = await runThreeFileDiscard([
        () => Promise.resolve(goneFile("a.ts")),
        () => Promise.resolve(goneFile("b.ts")),
        () => Promise.resolve(goneFile("c.ts")),
      ])
      try {
        await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull())
        expect(notifySuccess).toHaveBeenCalledTimes(1)
        expect(notifyWarning).not.toHaveBeenCalled()
        expect(notifyError).not.toHaveBeenCalled()
        const notice = notifySuccess.mock.calls[0]![0] as Prose
        expect(proseText(notice)).toBe("3 files were no longer there: a.ts, b.ts and c.ts.")
        expect(proseText(notice)).not.toContain("could not be discarded")
        expect(notice).toContainEqual(chip("a.ts"))
        expect(notice).toContainEqual(chip("b.ts"))
        expect(notice).toContainEqual(chip("c.ts"))
        expect([checked("a.ts"), checked("b.ts"), checked("c.ts")]).toEqual([false, false, false])
        expect(reconcileChanges).toHaveBeenCalledWith("s1")
      } finally {
        run.cleanupMock()
      }
    })

    it("handles all no answer alone", async () => {
      const run = await runThreeFileDiscard([
        () => Promise.reject(new TypeError("Failed to fetch")),
        () => Promise.reject(new TypeError("Failed to fetch")),
        () => Promise.reject(new TypeError("Failed to fetch")),
      ])
      try {
        const alert = await within(run.dialog).findByRole("alert")
        expect(screen.getByRole("dialog")).toBeTruthy()
        expect(alert.className).toContain("border-dux-warning")
        expect(alert.className).not.toContain("border-destructive")
        expect(within(run.dialog).queryByText("Try again in a moment")).toBeNull()
        expect(alert.textContent).toBe(
          "dux did not answer for 3 files (a.ts, b.ts and c.ts), so it is not known whether they were discarded. Look before trying again.",
        )
        expect(alert.textContent).not.toContain("could not be discarded")
        expect(notifySuccess).not.toHaveBeenCalled()
        expect(notifyWarning).not.toHaveBeenCalled()
        expect(notifyError).not.toHaveBeenCalled()
        expect([checked("a.ts"), checked("b.ts"), checked("c.ts")]).toEqual([true, true, true])
        expect(reconcileChanges).toHaveBeenCalledWith("s1")
      } finally {
        run.cleanupMock()
      }
    })

    it("handles all held by another device alone", async () => {
      const run = await runThreeFileDiscard([() => Promise.resolve(drivenResponse())])
      try {
        const alert = await within(run.dialog).findByRole("alert")
        expect(screen.getByRole("dialog")).toBeTruthy()
        expect(
          run.fetchStub.mock.calls.filter(([url]) =>
            String(url).startsWith("/api/v1/sessions/s1/git/discard"),
          ),
        ).toHaveLength(1)
        expect(alert.className).not.toContain("border-dux-warning")
        expect(alert.textContent).toBe(
          "1 file could not be discarded. a.ts: This agent is being driven from Firefox on Linux right now. 2 files were not sent (b.ts and c.ts): This agent is being driven from Firefox on Linux right now.",
        )
        expect(alert.textContent).not.toContain("not sent (a.ts")
        expect(alert.textContent).not.toContain("b.ts: This agent")
        expect(notifySuccess).not.toHaveBeenCalled()
        expect(notifyWarning).not.toHaveBeenCalled()
        expect(notifyError).not.toHaveBeenCalled()
        expect([checked("a.ts"), checked("b.ts"), checked("c.ts")]).toEqual([true, true, true])
        expect(reconcileChanges).toHaveBeenCalledWith("s1")
      } finally {
        run.cleanupMock()
      }
    })

    it("mix: discarded, no answer, discarded", async () => {
      const run = await runThreeFileDiscard([
        () => Promise.resolve(okResponse()),
        () => Promise.reject(new TypeError("Failed to fetch")),
        () => Promise.resolve(okResponse()),
      ])
      try {
        await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull())
        expect(notifyWarning).toHaveBeenCalledTimes(1)
        expect(notifySuccess).not.toHaveBeenCalled()
        expect(notifyError).not.toHaveBeenCalled()
        const notice = notifyWarning.mock.calls[0]![0] as Prose
        expect(proseText(notice)).toBe(
          "Discarded the changes to 2 files. dux did not answer for 1 file (b.ts), so it is not known whether it was discarded. Look before trying again.",
        )
        expect(proseText(notice)).not.toContain("could not be discarded")
        expect(notice).toContainEqual(chip("b.ts"))
        expect([checked("a.ts"), checked("b.ts"), checked("c.ts")]).toEqual([false, true, false])
        expect(reconcileChanges).toHaveBeenCalledWith("s1")
      } finally {
        run.cleanupMock()
      }
    })

    it("mix: no answer, refused, failed", async () => {
      const run = await runThreeFileDiscard([
        () => Promise.reject(new TypeError("Failed to fetch")),
        () => Promise.resolve(unstageRefusal("b.ts")),
        () => Promise.resolve(failedResponse()),
      ])
      try {
        const alert = await within(run.dialog).findByRole("alert")
        expect(screen.getByRole("dialog")).toBeTruthy()
        expect(alert.className).toContain("border-dux-warning")
        expect(alert.className).not.toContain("border-destructive")
        expect(within(run.dialog).queryByText("Try again in a moment")).toBeNull()
        expect(alert.textContent).toBe(
          "2 files could not be discarded. b.ts: Unstage b.ts before discarding it. c.ts: git failed to restore the file. dux did not answer for 1 file (a.ts), so it is not known whether it was discarded. Look before trying again.",
        )
        expect(alert.textContent).not.toContain("3 files could not be discarded")
        expect(notifySuccess).not.toHaveBeenCalled()
        expect(notifyWarning).not.toHaveBeenCalled()
        expect(notifyError).not.toHaveBeenCalled()
        expect([checked("a.ts"), checked("b.ts"), checked("c.ts")]).toEqual([true, true, true])
        expect(reconcileChanges).toHaveBeenCalledWith("s1")
      } finally {
        run.cleanupMock()
      }
    })

    it("mix: discarded, gone, discarded", async () => {
      const run = await runThreeFileDiscard([
        () => Promise.resolve(okResponse()),
        () => Promise.resolve(goneFile("b.ts")),
        () => Promise.resolve(okResponse()),
      ])
      try {
        await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull())
        expect(notifySuccess).toHaveBeenCalledTimes(1)
        expect(notifyWarning).not.toHaveBeenCalled()
        expect(notifyError).not.toHaveBeenCalled()
        const notice = notifySuccess.mock.calls[0]![0] as Prose
        expect(proseText(notice)).toBe(
          "Discarded the changes to 2 files. 1 file was no longer there: b.ts.",
        )
        expect(proseText(notice)).not.toContain("could not be discarded")
        expect(notice).toContainEqual(chip("b.ts"))
        expect([checked("a.ts"), checked("b.ts"), checked("c.ts")]).toEqual([false, false, false])
        expect(reconcileChanges).toHaveBeenCalledWith("s1")
      } finally {
        run.cleanupMock()
      }
    })

    it("mix: gone, refused, discarded", async () => {
      const run = await runThreeFileDiscard([
        () => Promise.resolve(goneFile("a.ts")),
        () => Promise.resolve(unstageRefusal("b.ts")),
        () => Promise.resolve(okResponse()),
      ])
      try {
        await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull())
        expect(notifyError).toHaveBeenCalledTimes(1)
        expect(notifySuccess).not.toHaveBeenCalled()
        expect(notifyWarning).not.toHaveBeenCalled()
        const notice = notifyError.mock.calls[0]![0] as Prose
        expect(proseText(notice)).toBe(
          "Discarded the unstaged changes to c.ts. Staged changes, if any, are kept. 1 file could not be discarded. b.ts: Unstage b.ts before discarding it. 1 file was no longer there: a.ts.",
        )
        expect(proseText(notice)).not.toContain("2 files could not be discarded")
        expect(notice).toContainEqual(chip("a.ts"))
        expect(notice).toContainEqual(chip("b.ts"))
        expect(notice).toContainEqual(chip("c.ts"))
        expect([checked("a.ts"), checked("b.ts"), checked("c.ts")]).toEqual([false, true, false])
        expect(reconcileChanges).toHaveBeenCalledWith("s1")
      } finally {
        run.cleanupMock()
      }
    })

    it("mix: discarded, refused, then held by another device", async () => {
      const run = await runThreeFileDiscard([
        () => Promise.resolve(okResponse()),
        () => Promise.resolve(unstageRefusal("b.ts")),
        () => Promise.resolve(drivenResponse()),
      ])
      try {
        await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull())
        expect(notifyError).toHaveBeenCalledTimes(1)
        expect(notifySuccess).not.toHaveBeenCalled()
        expect(notifyWarning).not.toHaveBeenCalled()
        const notice = notifyError.mock.calls[0]![0] as Prose
        expect(proseText(notice)).toBe(
          "Discarded the unstaged changes to a.ts. Staged changes, if any, are kept. 2 files could not be discarded. b.ts: Unstage b.ts before discarding it. c.ts: This agent is being driven from Firefox on Linux right now.",
        )
        expect(notice).toContainEqual(chip("a.ts"))
        expect(notice).toContainEqual(chip("b.ts"))
        expect(notice).toContainEqual(chip("c.ts"))
        expect(notice).toContainEqual(chip("Firefox on Linux"))
        expect([checked("a.ts"), checked("b.ts"), checked("c.ts")]).toEqual([false, true, true])
        expect(reconcileChanges).toHaveBeenCalledWith("s1")
      } finally {
        run.cleanupMock()
      }
    })
  })
})

// Each file group, and the pane header above them, carries an aggregate recap:
// the lines the visible rows add and remove between them, plus a quiet marker
// for the binaries, which carry no line counts at all.
describe("the changes pane's group recaps", () => {
  function counted(
    path: string,
    additions: number,
    deletions: number,
    binary = false,
    diffExcluded = false,
  ) {
    return {
      path,
      status: "M",
      additions,
      deletions,
      binary,
      diff_excluded: diffExcluded,
    }
  }

  function withCounted(
    staged: ReturnType<typeof counted>[],
    unstaged: ReturnType<typeof counted>[],
  ): DuxState {
    return {
      selectedSessionId: "s1",
      changes: { ...loadedChanges(), staged, unstaged },
    } as unknown as DuxState
  }

  function recap(scope: string) {
    return screen.getByLabelText(new RegExp(`^${scope}: `))
  }

  it("sums the lines of each group and of the pane as a whole", () => {
    mockState = withCounted(
      [counted("staged.ts", 12, 3)],
      [counted("a.ts", 7, 40), counted("b.ts", 0, 2)],
    )
    render(<ChangedFiles />)

    expect(recap("Staged").textContent).toBe("+12 −3")
    expect(recap("Unstaged").textContent).toBe("+7 −42")
    expect(recap("Changes").textContent).toBe("+19 −45")
  })

  // Big sums abbreviate so they cannot crowd the file count beside them, and
  // the spoken label keeps the exact figures the glyphs give up.
  it("abbreviates a big sum and keeps the full number in the label", () => {
    mockState = withCounted([], [counted("big.ts", 12345, 6789)])
    render(<ChangedFiles />)

    expect(recap("Unstaged").textContent).toBe("+12.3k −6.7k")
    expect(recap("Unstaged").getAttribute("aria-label")).toBe(
      "Unstaged: 12345 lines added, 6789 lines removed",
    )
  })

  // Under a thousand nothing changes, and no thousands separator appears: the
  // rows below carry none either.
  it("prints a sum under a thousand plainly", () => {
    mockState = withCounted([], [counted("big.ts", 999, 100)])
    render(<ChangedFiles />)

    expect(recap("Unstaged").textContent).toBe("+999 −100")
  })

  // The pane header's recap gives way before the title and the ⋯ trigger, and a
  // group heading's before its count badge, a whole figure at a time: one that
  // does not fit drops to a clipped second line, the first one included, and is
  // never cut to "+17.9…". jsdom lays nothing out, so the classes that produce
  // it are what is pinned.
  it("lets a recap give way a whole figure at a time", () => {
    mockState = withCounted([], [counted("big.ts", 12345, 9999), counted("logo.png", 0, 0, true)])
    render(<ChangedFiles />)

    for (const scope of ["Changes", "Unstaged"]) {
      const line = recap(scope)
      expect(line.className.split(/\s+/)).toEqual(
        expect.arrayContaining(["min-w-0", "flex-wrap", "overflow-hidden", "h-4"]),
      )
      expect(line.className).not.toMatch(/\b(shrink-0|truncate|text-ellipsis)\b/)
      expect(line.firstElementChild?.textContent).toBe("")
      const figures = Array.from(line.children).slice(1)
      expect(figures.map((figure) => figure.textContent)).toEqual(["+12.3k", " −9.9k", " · 1 bin"])
      for (const figure of figures) {
        expect(figure.className.split(/\s+/)).toEqual(
          expect.arrayContaining(["shrink-0", "whitespace-pre"]),
        )
      }
    }
  })

  // Only LINE counts abbreviate: the badge beside the sum counts files, and it
  // is printed exactly.
  it("leaves the group's file count exact beside an abbreviated sum", () => {
    mockState = withCounted(
      [],
      Array.from({ length: 12 }, (_, index) => counted(`f${index}.ts`, 1000, 0)),
    )
    render(<ChangedFiles />)

    expect(recap("Unstaged").textContent).toBe("+12k")
    expect(screen.getByText("12")).toBeTruthy()
  })

  // The recap describes exactly the rows visible beneath it, which is the
  // filtered set, matching the first number in the group badge's "1 of 2".
  it("follows the filter, describing only the rows still on screen", () => {
    mockState = withCounted(
      [],
      [counted("src/a.ts", 10, 1), counted("docs/b.md", 100, 5)],
    )
    render(<ChangedFiles />)
    expect(recap("Unstaged").textContent).toBe("+110 −6")

    fireEvent.change(screen.getByLabelText("Filter changed files"), {
      target: { value: "src/" },
    })

    expect(recap("Unstaged").textContent).toBe("+10 −1")
    expect(recap("Changes").textContent).toBe("+10 −1")
  })

  it("marks the binaries quietly beside the line counts", () => {
    mockState = withCounted(
      [],
      [counted("a.ts", 5, 1), counted("logo.png", 0, 0, true)],
    )
    render(<ChangedFiles />)

    expect(recap("Unstaged").textContent).toBe("+5 −1 · 1 bin")
    expect(recap("Unstaged").getAttribute("aria-label")).toBe(
      "Unstaged: 5 lines added, 1 line removed, 1 binary file",
    )
  })

  it("marks a diff-excluded file with its own marker and tally", () => {
    mockState = withCounted(
      [],
      [counted("a.ts", 5, 1), counted("locked.txt", 0, 0, false, true)],
    )
    render(<ChangedFiles />)

    expect(recap("Unstaged").textContent).toBe("+5 −1 · 1 excl")
    expect(recap("Unstaged").getAttribute("aria-label")).toBe(
      "Unstaged: 5 lines added, 1 line removed, 1 excluded file",
    )
    expect(screen.getByText("Excl")).toBeTruthy()
  })

  // An all-binary group has no lines to report, so it says so rather than
  // claiming "+0 −0".
  it("says only the binary count for a group with no lines in it", () => {
    mockState = withCounted(
      [],
      [counted("logo.png", 0, 0, true), counted("clip.mp4", 0, 0, true)],
    )
    render(<ChangedFiles />)

    expect(recap("Unstaged").textContent).toBe("2 bin")
    expect(screen.queryByText("+0")).toBeNull()
  })

  // A group whose files changed no lines and are not binary (a mode change, an
  // empty new file) gets no recap at all.
  it("renders no recap for a lineless, binary-free group", () => {
    mockState = withCounted([], [counted("mode-only.sh", 0, 0)])
    render(<ChangedFiles />)

    expect(screen.queryByLabelText(/^Unstaged: /)).toBeNull()
    expect(screen.queryByLabelText(/^Changes: /)).toBeNull()
  })

  // An empty group is hidden entirely, recap and all.
  it("shows no staged recap while nothing is staged", () => {
    mockState = withCounted([], [counted("a.ts", 1, 0)])
    render(<ChangedFiles />)

    expect(screen.queryByLabelText(/^Staged: /)).toBeNull()
    expect(recap("Changes").textContent).toBe("+1")
  })
})

// The header's editor button, whichever element it is (a button on a computer,
// a link on a phone): the one control that says the word "Editor".
function editorControl(): HTMLElement {
  return screen.getByText("Editor").closest("button, a")!
}

// The pane header's direct route to the editor for the agent whose changes are
// on screen. One button, one act: the in-page overlay on a computer, the
// standalone editor's address on a phone (where the overlay renders nothing at
// all), with the new-tab variant left to the row menus.
describe("the Changes pane header's Editor button", () => {
  const editorButton = editorControl
  const actionsTrigger = () => screen.getByLabelText("Changes actions")

  afterEach(() => {
    setViewportWidth(1024)
  })

  it("opens the in-page editor for the selected agent on a computer", () => {
    setViewportWidth(1024)
    render(<ChangedFiles />)

    fireEvent.click(editorButton())

    expect(openEditor).toHaveBeenCalledTimes(1)
    expect(openEditor).toHaveBeenCalledWith({ kind: "agent", sessionId: "s1" })
  })

  // The overlay is the act; the new-tab variant stays a menu item rather than
  // riding a modifier on this button, so on a computer it is not an anchor.
  it("is a plain button on a computer, with no address of its own", () => {
    setViewportWidth(1024)
    render(<ChangedFiles />)

    expect(editorButton().getAttribute("href")).toBeNull()
  })

  // On a phone the overlay renders null, so the button is the same anchor the
  // phone's menu entries are: the standalone editor's own address.
  it("navigates to the standalone editor's address on a phone", () => {
    setViewportWidth(400)
    render(<ChangedFiles />)

    const link = editorButton()
    expect(link.tagName).toBe("A")
    expect(link.getAttribute("href")).toBe(standaloneEditorHash(agentRoot("s1")))
    expect(link.getAttribute("target")).toBe("_blank")
    expect(link.getAttribute("rel")).toBe("opener")

    fireEvent.click(link)
    expect(openEditor).not.toHaveBeenCalled()
  })

  it("sits beside the pane's ⋯, in the header's action cell", () => {
    render(<ChangedFiles />)
    const button = editorButton()
    const ellipsis = actionsTrigger()

    // Its fold wrapper adds no box of its own, so the cell is the closest
    // card action, the `⋯`'s own parent.
    expect(button.closest('[data-slot="card-action"]')).toBe(ellipsis.parentElement)
    expect(
      ellipsis.compareDocumentPosition(button) &
        Node.DOCUMENT_POSITION_PRECEDING,
    ).toBeTruthy()
    // The misclick spacing between two adjacent icon squares.
    expect(ellipsis.parentElement!.className).toContain("gap-2")
  })

  // One cluster, one look: the editor button wears the `⋯`'s outline variant, so
  // it reads as a button rather than a bare glyph. jsdom cannot paint, so the
  // shared Button's variant classes are what is pinned.
  it("wears the ⋯'s outline variant at the same height token", () => {
    render(<ChangedFiles />)
    for (const control of [editorButton(), actionsTrigger()]) {
      const classes = control.className.split(/\s+/)
      expect(classes).toContain("border-border")
      // 32px, 40px on a phone and under a finger: a square for the ⋯, the
      // same height for the labelled button.
      expect(classes.some((c) => /^(size|h)-8$/.test(c))).toBe(true)
      expect(classes.some((c) => /^max-md:(size|h)-10$/.test(c))).toBe(true)
      expect(classes.some((c) => /^pointer-coarse:(size|h)-10$/.test(c))).toBe(true)
    }
  })

  it("shows the word Editor beside its icon, and the icon alone on a phone", () => {
    render(<ChangedFiles />)
    const button = editorButton()
    expect(button.querySelector("svg")).toBeTruthy()
    expect(button.textContent).toBe("Editor")
    expect(screen.getByText("Editor").className).toContain("max-md:sr-only")
  })

  it("is named Editor for a screen reader, and hints Open editor on hover", () => {
    render(<ChangedFiles />)
    expect(screen.getByRole("button", { name: "Editor" })).toBe(editorButton())
    const cell = editorButton().parentElement!
    expect(
      within(cell)
        .getAllByTestId("tooltip-content")
        .some((node) => node.textContent === "Open editor"),
    ).toBe(true)
  })

  // The pane with no editor target is not a pane with a disabled button: there
  // is no header at all, because there is no agent behind it.
  it("is absent when no agent or terminal is selected", () => {
    mockState = {
      selectedSessionId: null,
      selectedTarget: null,
      changes: loadedChanges(),
    } as unknown as DuxState
    render(<ChangedFiles />)

    expect(screen.queryByText("Editor")).toBeNull()
    expect(screen.getByText("No agent or terminal selected")).toBeTruthy()
    expect(screen.getByText("Select an agent to see its changes.")).toBeTruthy()
  })

  // A project's or standalone terminal owns no agent, so no session id is
  // selected, yet something is: the pane must not say nothing is.
  it("says a selected terminal has no changes, not that nothing is selected", () => {
    mockState = {
      selectedSessionId: null,
      selectedTarget: { kind: "terminal", terminalId: "t1", owner: { kind: "standalone" } },
      changes: loadedChanges(),
    } as unknown as DuxState
    render(<ChangedFiles />)

    expect(screen.queryByText("Editor")).toBeNull()
    expect(screen.getByText("A terminal has no changes to show")).toBeTruthy()
    expect(screen.getByText("Select an agent to see its changes.")).toBeTruthy()
    expect(screen.queryByText("No agent or terminal selected")).toBeNull()
  })
})

// jsdom lays nothing out, so the header's widths are given: its own content
// box, the title's text, the editor button and the ⋯'s square. Returns the undo.
function headerWidth(width: number): () => void {
  const spies = [
    vi.spyOn(Element.prototype, "clientWidth", "get").mockImplementation(function (this: Element) {
      return this.getAttribute("data-slot") === "card-header" ? width : 0
    }),
    vi.spyOn(Element.prototype, "scrollWidth", "get").mockImplementation(function (this: Element) {
      if (this.getAttribute("aria-label")?.startsWith("Changes: ")) return 120
      return this.getAttribute("data-slot") === "card-title" ? 67 : 0
    }),
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockImplementation(function (this: HTMLElement) {
      if (this.getAttribute("aria-label") === "Changes actions") return 32
      return this.getAttribute("data-slot") === "button" && this.textContent === "Editor" ? 86 : 0
    }),
  ]
  return () => spies.forEach((spy) => spy.mockRestore())
}

// A narrow pane keeps its title clear of the buttons by moving the editor
// button into the ⋯. It stays laid out, out of sight, so the header can still
// measure the width it needs to come back.
describe("the Changes pane header in a narrow pane", () => {
  let restore: () => void = () => {}
  afterEach(() => restore())

  async function openMenu() {
    fireEvent.click(screen.getByLabelText("Changes actions"))
    return within(await screen.findByRole("menu"))
  }

  // The title is 67px, the editor button 86px and the ⋯ 32px, with 0px gaps in
  // jsdom: 185px needed plus one pixel of slack, so a pane of 185px folds and
  // one of 186px does not.
  it("moves Open editor into the ⋯ when the title and the button do not fit", async () => {
    restore = headerWidth(120)
    render(<ChangedFiles />)
    expect(editorControl().closest(".invisible")).toBeTruthy()

    const items = (await openMenu()).getAllByRole("menuitem")
    expect(items[0]!.textContent).toBe("Open editor")
    expect(items[0]!.querySelector("svg")).toBeTruthy()
    fireEvent.click(items[0]!)
    expect(openEditor).toHaveBeenCalledWith({ kind: "agent", sessionId: "s1" })
  })

  it("folds at the title, the button and the ⋯ plus nothing to spare, and not with a pixel over", () => {
    restore = headerWidth(185)
    render(<ChangedFiles />)
    expect(editorControl().closest(".invisible")).toBeTruthy()
    cleanup()
    restore()
    restore = headerWidth(186)
    render(<ChangedFiles />)
    expect(editorControl().closest(".invisible")).toBeNull()
  })

  // The recap's own text is 120px here, so a pane that holds the title and the
  // buttons (67 + 86 + 32 = 185px) but not the recap as well keeps the button:
  // the recap is what shrinks.
  it("keeps the button while only the summary has to shrink", () => {
    restore = headerWidth(200)
    mockState = {
      selectedSessionId: "s1",
      changes: {
        ...loadedChanges(),
        unstaged: [
          { path: "a.ts", status: "M", additions: 7, deletions: 2, binary: false, diff_excluded: false },
        ],
      },
    } as unknown as DuxState
    render(<ChangedFiles />)
    expect(editorControl().closest(".invisible")).toBeNull()
    expect(screen.getByLabelText(/^Changes: .*added/)).toBeTruthy()
  })

  it("hands focus to the ⋯ when the button holding it folds away", () => {
    const observers: (() => void)[] = []
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(cb: () => void) {
          observers.push(cb)
        }
        observe() {}
        unobserve() {}
        disconnect() {}
      },
    )
    restore = headerWidth(400)
    render(<ChangedFiles />)
    editorControl().focus()

    restore()
    restore = headerWidth(120)
    act(() => observers.forEach((cb) => cb()))
    expect(editorControl().closest(".invisible")).toBeTruthy()
    expect(document.activeElement).toBe(screen.getByLabelText("Changes actions"))
  })

  it("keeps it in the header, and out of the ⋯, when it fits", async () => {
    restore = headerWidth(400)
    render(<ChangedFiles />)
    expect(editorControl().closest(".invisible")).toBeNull()
    expect(
      (await openMenu()).queryByText("Open editor"),
    ).toBeNull()
  })
})

// The Changes pane no longer has a terminal button of its own: the centre
// pane's New tab… and the agent's menu open one.
describe("the Changes pane header and terminals", () => {
  it("has no New terminal button, in the header or folded into the ⋯", async () => {
    render(<ChangedFiles />)
    expect(screen.queryByLabelText("New terminal")).toBeNull()
    expect(screen.queryByText("New terminal")).toBeNull()
    cleanup()
    const restore = headerWidth(120)
    try {
      render(<ChangedFiles />)
      fireEvent.click(screen.getByLabelText("Changes actions"))
      const menu = within(await screen.findByRole("menu"))
      expect(menu.queryByText("New terminal")).toBeNull()
    } finally {
      restore()
    }
  })
})

// An agent whose worktree held an unignored node_modules (~29k untracked files)
// once froze the whole browser tab on selection. Two measured causes lived in
// this pane: every changed file mounted a full row (no windowing), and each
// row's base-ui Checkbox read its hidden input's `labels` after EVERY commit,
// which walks the whole document, so a mount or re-render of n rows cost
// O(n^2). In the preview repro that lookup alone took 1.2 s at 1000 rows, 4.8 s
// at 2000 and 13.2 s at 4000. These pin both fixes.
describe("huge-changes repro: the pane with thousands of changed files", () => {
  function manyUntracked(count: number): Array<[string, string]> {
    return Array.from({ length: count }, (_, index): [string, string] => [
      `web/node_modules/pkg${Math.floor(index / 50)}/lib/file${index % 50}.js`,
      "?",
    ])
  }

  it("mounts a bounded number of rows however long the list is", () => {
    mockState = withFiles([], manyUntracked(2000))
    render(<ChangedFiles />)
    const rows = screen.getAllByRole("row").length
    expect(rows, `2000 changed files mounted ${rows} rows`).toBeLessThanOrEqual(300)
  })

  it("does not look up a label per row on every commit", () => {
    const descriptor = Object.getOwnPropertyDescriptor(
      HTMLInputElement.prototype,
      "labels",
    )
    expect(descriptor?.get, "jsdom implements input.labels").toBeTruthy()
    let reads = 0
    Object.defineProperty(HTMLInputElement.prototype, "labels", {
      configurable: true,
      get(this: HTMLInputElement) {
        reads += 1
        return descriptor!.get!.call(this)
      },
    })
    try {
      mockState = withFiles([], manyUntracked(200))
      const view = render(<ChangedFiles />)
      const onMount = reads
      reads = 0
      // An unrelated store update hands the pane a new state object, as
      // `useDux` does on every setState anywhere in the app.
      mockState = { ...mockState }
      view.rerender(<ChangedFiles />)
      const onRerender = reads
      expect(
        { onMount: onMount <= 10, onRerender: onRerender <= 10 },
        `label lookups scale with rows: ${onMount} on mount, ${onRerender} on a re-render of 200 rows`,
      ).toEqual({ onMount: true, onRerender: true })
    } finally {
      Object.defineProperty(HTMLInputElement.prototype, "labels", descriptor!)
    }
  })
})

// The windowed list has to keep every behaviour the full list had: the section
// headings fold, the window follows the scroll, a focused row survives being
// scrolled away, and a row's menu still opens.
describe("the Changes pane's windowed list", () => {
  function numbered(count: number): Array<[string, string]> {
    return Array.from({ length: count }, (_, index): [string, string] => [
      `src/file${index}.ts`,
      "M",
    ])
  }

  function scrollTo(top: number) {
    const el = document.querySelector(
      '[data-slot="scroll-area-viewport"]',
    ) as HTMLElement
    Object.defineProperty(el, "scrollTop", { configurable: true, value: top })
    fireEvent.scroll(el)
  }

  // Default desktop heights: a 32px heading, then 42px rows.
  const ROW_2500 = 32 + 2500 * 42

  it("folds a section's rows away under its heading and brings them back", () => {
    mockState = withFiles([["staged.ts", "M"]], [["a.ts", "M"]])
    render(<ChangedFiles />)
    const heading = screen.getByRole("button", { name: /^Staged/ })
    expect(heading.getAttribute("aria-expanded")).toBe("true")

    fireEvent.click(heading)

    expect(heading.getAttribute("aria-expanded")).toBe("false")
    expect(screen.queryByText("staged.ts")).toBeNull()
    expect(screen.getByText("a.ts")).toBeTruthy()

    fireEvent.click(heading)
    expect(screen.getByText("staged.ts")).toBeTruthy()
  })

  it("points each heading at the container holding its own rows", () => {
    mockState = withFiles([["staged.ts", "M"]], [["a.ts", "M"]])
    render(<ChangedFiles />)
    for (const [name, mine, theirs] of [
      [/^Staged/, "staged.ts", "a.ts"],
      [/^Unstaged/, "a.ts", "staged.ts"],
    ] as const) {
      const id = screen.getByRole("button", { name }).getAttribute("aria-controls")
      expect(id).toBeTruthy()
      const rows = document.getElementById(id!)
      expect(rows).toBeTruthy()
      expect(within(rows!).getByText(mine)).toBeTruthy()
      expect(within(rows!).queryByText(theirs)).toBeNull()
    }
  })

  it("mounts the rows the scroll position shows rather than the first screenful", () => {
    mockState = withFiles([], numbered(5000))
    render(<ChangedFiles />)
    expect(screen.getByText("src/file0.ts")).toBeTruthy()
    expect(screen.queryByText("src/file2500.ts")).toBeNull()

    scrollTo(ROW_2500)

    expect(screen.getByText("src/file2500.ts")).toBeTruthy()
    expect(screen.queryByText("src/file0.ts")).toBeNull()
    expect(screen.getAllByRole("row").length).toBeLessThanOrEqual(60)
  })

  it("keeps a focused row mounted when it is scrolled out of the window", () => {
    mockState = withFiles([], numbered(5000))
    render(<ChangedFiles />)
    const box = screen.getByLabelText("Select src/file3.ts")
    act(() => box.focus())
    expect(document.activeElement).toBe(box)

    scrollTo(ROW_2500)

    expect(screen.getByText("src/file2500.ts")).toBeTruthy()
    expect(box.isConnected).toBe(true)
    expect(document.activeElement).toBe(box)
  })

  // The row's ⋯ menu is portaled out of the list, so focus moving into it
  // looks like focus leaving the list. It has not: the menu is the row's own,
  // and unmounting the row would take the open menu with it.
  it("keeps the row pinned while focus is in that row's own menu", async () => {
    mockState = withFiles([], numbered(5000))
    render(<ChangedFiles />)
    const trigger = screen.getByLabelText("Actions for src/file3.ts")
    act(() => trigger.focus())
    fireEvent.click(trigger)
    const menu = await screen.findByRole("menu")
    const item = within(menu).getByText("Stage").closest('[role="menuitem"]') as HTMLElement
    act(() => item.focus())
    expect(menu.contains(document.activeElement)).toBe(true)

    scrollTo(ROW_2500)

    expect(screen.getByText("src/file2500.ts")).toBeTruthy()
    expect(trigger.isConnected).toBe(true)
    expect(screen.getByRole("menu")).toBeTruthy()
  })

  it("releases the pin once focus leaves the list", () => {
    mockState = withFiles([], numbered(5000))
    render(<ChangedFiles />)
    act(() => screen.getByLabelText("Select src/file3.ts").focus())
    act(() => screen.getByLabelText("Filter changed files").focus())

    scrollTo(ROW_2500)

    expect(screen.queryByText("src/file3.ts")).toBeNull()
  })

  // Edit is offered on both layouts. A computer opens the in-page overlay; a
  // phone moves this same tab to the standalone editor's address, in file mode.
  it.each([
    {
      layout: "a computer",
      width: 1024,
      overlayCalls: [[{ kind: "agent", sessionId: "s1" }, "a.ts"]],
      hash: "",
    },
    {
      layout: "a phone",
      width: 400,
      overlayCalls: [],
      hash: "#/editor/agent/s1/file/a.ts",
    },
  ])("mounts a row's menu only once it is opened, and it still opens, on $layout", async ({ width, overlayCalls, hash }) => {
    setViewportWidth(width)
    mockState = withFiles([], [["a.ts", "M"]])
    render(<ChangedFiles />)
    expect(document.querySelector('[data-slot="dropdown-menu-content"]')).toBeNull()

    fireEvent.click(screen.getByLabelText("Actions for a.ts"))

    const menu = within(await screen.findByRole("menu"))
    expect(menu.getByText("Stage")).toBeTruthy()
    expect(menu.getByText("Discard…")).toBeTruthy()
    const edit = menu.getByRole("menuitem", { name: "Edit" })
    // jsdom applies no stylesheet, so the class is what says it is shown.
    expect(edit.className).not.toMatch(/(^|\s)hidden(\s|$)/)
    expect(edit.querySelector("svg")).toBeTruthy()

    fireEvent.click(edit)
    expect(openEditor.mock.calls).toEqual(overlayCalls)
    expect(window.location.hash).toBe(hash)
  })
})

// A wholly untracked folder is one row on the wire: it reads as a folder
// (trailing slash and file count) and does not open a diff on click.
describe("a folded folder row", () => {
  function withFolder(): DuxState {
    return {
      selectedSessionId: "s1",
      changes: {
        ...loadedChanges(),
        unstaged: [
          {
            path: "node_modules",
            status: "??",
            additions: 0,
            deletions: 0,
            binary: false,
            diff_excluded: false,
            kind: "directory",
            file_count: 28747,
          },
          {
            path: "vendor/lib",
            status: "??",
            additions: 0,
            deletions: 0,
            binary: false,
            diff_excluded: false,
            kind: "nested_repository",
          },
        ],
      },
    } as unknown as DuxState
  }

  it("shows the path with a trailing slash and the file count as text", () => {
    mockState = withFolder()
    render(<ChangedFiles />)
    expect(screen.getByText("node_modules/")).toBeTruthy()
    expect(screen.getByText("28,747 files")).toBeTruthy()
    expect(screen.getByText("vendor/lib/")).toBeTruthy()
    expect(screen.getByText("nested repository")).toBeTruthy()
  })

  it("counts the files inside the folder in the group's badge", () => {
    mockState = withFolder()
    render(<ChangedFiles />)
    const heading = screen.getByText("Unstaged").closest("button") as HTMLElement
    expect(within(heading).getByText("28,748")).toBeTruthy()
  })

  it("counts the files inside a checked folder on the bulk bar", () => {
    mockState = withFolder()
    render(<ChangedFiles />)
    fireEvent.click(screen.getByLabelText("Select node_modules"))
    expect(selectionMenu().getByText("Stage 28,747")).toBeTruthy()
    expect(selectionMenu().getByText("Discard 28,747…")).toBeTruthy()
  })

  // The bulk discard names what the user confirmed for each folder, so the
  // server can refuse one that changed kind since the dialog opened.
  it("tells the server what each folder was when the bulk discard was confirmed", async () => {
    mockState = withFolder()
    render(<ChangedFiles />)
    fireEvent.click(screen.getByLabelText("Select node_modules"))
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: "Discard 28,747…" }))
    // One ticked entry uses the single-row copy, which deletes a folder.
    const dialog = screen.getByRole("dialog")
    expect((dialog.textContent ?? "").replace(/\s+/g, " ")).toContain(
      "Delete the untracked folder node_modules/?",
    )
    fireEvent.click(within(dialog).getByRole("button", { name: "Delete" }))
    await act(() => discardMany.mock.results[0]!.value as Promise<unknown>)
    expect(discardMany).toHaveBeenCalledWith("s1", ["node_modules"], {
      node_modules: { kind: "directory", files: 28747 },
    })
  })

  it("does not open a diff when a folder row is clicked", () => {
    mockState = withFolder()
    render(<ChangedFiles />)
    fireEvent.click(screen.getByText("node_modules/"))
    expect(openEditor).not.toHaveBeenCalled()
  })

  function withWorktree(): DuxState {
    const base = withFolder()
    return {
      ...base,
      changes: {
        ...base.changes,
        unstaged: [
          ...base.changes.unstaged,
          {
            path: "inner-wt",
            status: "??",
            additions: 0,
            deletions: 0,
            binary: false,
            diff_excluded: false,
            kind: "linked_worktree",
          },
        ],
      },
    } as unknown as DuxState
  }

  // A verb with nothing to act on is not offered as a click that silently
  // does nothing: it is disabled, and the menu says why on the item itself.
  it("disables a bulk verb whose count is zero and says why", () => {
    mockState = withWorktree()
    render(<ChangedFiles />)
    fireEvent.click(screen.getByLabelText("Select inner-wt"))

    const stage = selectionMenu().getByRole("menuitem", { name: /Stage 0/ })
    const discard = selectionMenu().getByRole("menuitem", { name: /Discard 0/ })
    expect(stage.getAttribute("aria-disabled")).toBe("true")
    expect(discard.getAttribute("aria-disabled")).toBe("true")
    const reason = (item: HTMLElement) =>
      document.getElementById(item.getAttribute("aria-describedby") ?? "")?.textContent ?? ""
    expect(reason(stage)).toMatch(/^Nothing selected can be staged/)
    expect(reason(discard)).toMatch(/^Nothing selected can be discarded/)
  })

  // In a mixed selection the rows a bulk stage leaves out are named with why,
  // because they did not move and nothing on screen says so.
  it("names the rows a mixed bulk stage left out", async () => {
    mockState = withWorktree()
    render(<ChangedFiles />)
    fireEvent.click(screen.getByLabelText("Select node_modules"))
    fireEvent.click(screen.getByLabelText("Select inner-wt"))

    fireEvent.click(selectionMenu().getByRole("menuitem", { name: /Stage 28,747/ }))
    await act(() => stageMany.mock.results[0]!.value as Promise<unknown>)

    expect(stageMany).toHaveBeenCalledWith("s1", ["node_modules"])
    const notice = notifyInfo.mock.calls.map((call) => proseText(call[0] as Prose))
    expect(notice).toContain(
      "1 selected row was left out: inner-wt/ is a worktree of this repository, which staging would record as a link.",
    )
  })

  // A bulk change the server refused changed nothing, so nothing may describe
  // its outcome: no notice of what it left out, and the checks stay.
  it("says only the refusal when a bulk stage or discard another device drives is refused", async () => {
    const driven = "This agent is being driven from Firefox on Linux right now."
    mockState = withWorktree()
    render(<ChangedFiles />)
    fireEvent.click(screen.getByLabelText("Select node_modules"))
    fireEvent.click(screen.getByLabelText("Select inner-wt"))

    stageMany.mockRejectedValueOnce(new Error(driven))
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: /Stage 28,747/ }))
    await act(() => (stageMany.mock.results[0]!.value as Promise<unknown>).catch(() => {}))
    expect(notifyError).toHaveBeenCalledWith(driven)
    expect(notifyInfo).not.toHaveBeenCalled()

    notifyError.mockClear()
    discardMany.mockResolvedValueOnce({
      done: [],
      failed: [],
      stopped: { message: driven, unsent: 1 },
    })
    fireEvent.click(selectionMenu().getByRole("menuitem", { name: /Discard 28,747/ }))
    const dialog = screen.getByRole("dialog")
    fireEvent.click(within(dialog).getByRole("button", { name: "Discard" }))
    await act(() => discardMany.mock.results[0]!.value as Promise<unknown>)
    expect(within(dialog).getByText(driven)).toBeTruthy()
    expect(notifyError).not.toHaveBeenCalled()
    expect(notifyInfo).not.toHaveBeenCalled()
    expect(screen.getByLabelText("Select node_modules").getAttribute("aria-checked")).toBe("true")
  })

  it("names the rows a mixed bulk discard left out", async () => {
    mockState = withWorktree()
    render(<ChangedFiles />)
    fireEvent.click(screen.getByLabelText("Select node_modules"))
    fireEvent.click(screen.getByLabelText("Select inner-wt"))

    fireEvent.click(selectionMenu().getByRole("menuitem", { name: /Discard 28,747/ }))
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Discard" }))
    await act(() => discardMany.mock.results[0]!.value as Promise<unknown>)

    const notice = notifyInfo.mock.calls.map((call) => proseText(call[0] as Prose))
    expect(notice).toContain(
      "1 selected row was left out: inner-wt/ is a worktree of this repository, which the worktree manager removes.",
    )
  })

  it("leaves a worktree of this repository out of the bar's counts", () => {
    const base = withFolder()
    mockState = {
      ...base,
      changes: {
        ...base.changes,
        unstaged: [
          ...base.changes.unstaged,
          {
            path: "inner-wt",
            status: "??",
            additions: 0,
            deletions: 0,
            binary: false,
            diff_excluded: false,
            kind: "linked_worktree",
          },
        ],
      },
    } as unknown as DuxState
    render(<ChangedFiles />)
    fireEvent.click(screen.getByLabelText("Select node_modules"))
    fireEvent.click(screen.getByLabelText("Select inner-wt"))
    expect(selectionMenu().getByText("Stage 28,747")).toBeTruthy()
    expect(selectionMenu().getByText("Discard 28,747…")).toBeTruthy()
  })

  it("offers no menu for a row nothing acts on, and the row says what it is", async () => {
    mockState = {
      selectedSessionId: "s1",
      changes: {
        ...loadedChanges(),
        unstaged: [
          {
            path: "vendor",
            status: "??",
            additions: 0,
            deletions: 0,
            binary: false,
            diff_excluded: false,
            kind: "directory",
            file_count: 0,
            nested_repositories: 2,
          },
          {
            path: "inner-wt",
            status: "??",
            additions: 0,
            deletions: 0,
            binary: false,
            diff_excluded: false,
            kind: "linked_worktree",
          },
        ],
      },
    } as unknown as DuxState
    render(<ChangedFiles />)
    // Neither is staged nor discarded: the server refuses a worktree of this
    // repository, and a folder holding only repositories has nothing a stage
    // or a delete would act on. A menu with nothing in it is no menu, so the
    // rows carry no trigger; their labels say what they are.
    expect(screen.getByText("worktree of this repository")).toBeTruthy()
    expect(screen.getByText("2 nested repositories")).toBeTruthy()
    for (const path of ["vendor", "inner-wt"]) {
      expect(screen.queryByLabelText(`Actions for ${path}`)).toBeNull()
    }
  })

  // Staging a folder stages its files and leaves the repositories inside it
  // out; the rows moving says the stage happened, but only a message can say
  // what was left behind.
  it("says which repositories a folder stage left out", async () => {
    mockState = withFolder()
    stageOne.mockResolvedValueOnce({ left_out_repositories: 1, left_out_worktrees: 2 })
    render(<ChangedFiles />)
    fireEvent.click(screen.getByLabelText("Actions for node_modules"))
    const menu = within(await screen.findByRole("menu"))
    fireEvent.click(menu.getByText("Stage"))
    await vi.waitFor(() => expect(notifyInfo).toHaveBeenCalledTimes(1))
    expect(String(notifyInfo.mock.calls[0]![0])).toContain(
      "left out 1 nested repository and 2 worktrees of this repository",
    )
  })

  it("offers staging and discarding the folder but no editor", async () => {
    mockState = withFolder()
    render(<ChangedFiles />)
    fireEvent.click(screen.getByLabelText("Actions for node_modules"))
    const menu = within(await screen.findByRole("menu"))
    expect(menu.getByText("Stage")).toBeTruthy()
    expect(menu.getByText("Discard…")).toBeTruthy()
    expect(menu.queryByText("Edit")).toBeNull()
  })
})

// While this page does not drive the agent, the pane still reads (the list,
// diffs, the filter, refresh) but offers no git write: the server refuses them
// from a page that does not drive the row, and a control that only ever earns
// a refusal is a lie about what this page can do.
describe("the Changes pane while this page does not drive the agent", () => {
  const OTHER =
    "This agent is active on another device, so actions that modify it are disabled. Take over the agent to use them here."
  let retire: (() => void) | null = null
  function driveElsewhere() {
    act(() => {
      retire = registerPaneCover("s1", "card", { row: agentRowKey("s1"), driver: "other" })
    })
  }
  function takeOver() {
    act(() => {
      retire?.()
      retire = registerPaneCover("s1", "none", { row: agentRowKey("s1"), driver: "this" })
    })
  }
  beforeEach(() => stageOne.mockClear())
  afterEach(() => {
    retire?.()
    retire = null
    resetPaneCovers()
  })

  const itemOf = (menu: ReturnType<typeof within>, text: string) =>
    menu.getByText(text).closest('[role="menuitem"]') as HTMLElement
  const reasonOf = (item: HTMLElement) => {
    const id = item.getAttribute("aria-describedby")
    return id ? document.getElementById(id)?.textContent ?? null : null
  }

  it("greys out commit, push and pull with the reason and keeps refresh", async () => {
    mockState = withFiles([["staged.ts", "M"]], [])
    driveElsewhere()
    render(<ChangedFiles />)
    fireEvent.click(screen.getByLabelText("Changes actions"))
    const menu = within(await screen.findByRole("menu"))
    for (const text of ["Commit…", "Push", "Pull"]) {
      const item = itemOf(menu, text)
      expect(item.getAttribute("aria-disabled"), text).toBe("true")
      expect(reasonOf(item), text).toBe(OTHER)
    }
    expect(menu.getAllByText(OTHER)).toHaveLength(1)
    expect(itemOf(menu, "Refresh changes").getAttribute("aria-disabled")).not.toBe("true")
  })

  it("greys out a row's stage and discard but keeps its editor", async () => {
    mockState = withFiles([], [["a.ts", "M"]])
    driveElsewhere()
    render(<ChangedFiles />)
    fireEvent.click(screen.getByLabelText("Actions for a.ts"))
    const menu = within(await screen.findByRole("menu"))
    for (const text of ["Stage", "Discard…"]) {
      const item = itemOf(menu, text)
      expect(item.getAttribute("aria-disabled"), text).toBe("true")
      expect(reasonOf(item), text).toBe(OTHER)
    }
    expect(itemOf(menu, "Edit").getAttribute("aria-disabled")).not.toBe("true")
    fireEvent.click(itemOf(menu, "Stage"))
    expect(stageOne).not.toHaveBeenCalled()
  })

  // The reason covers Stage and Discard, not Edit: it sits over them, below
  // the Edit that stays live, and never above it.
  it("says a row's reason over the writes it greys, beneath the live Edit", async () => {
    mockState = withFiles([], [["a.ts", "M"]])
    driveElsewhere()
    render(<ChangedFiles />)
    fireEvent.click(screen.getByLabelText("Actions for a.ts"))
    const layout = menuLayout(await screen.findByRole("menu"))
    expect(layout).toEqual(["Edit", "---", `reason: ${OTHER}`, "Stage", "---", "Discard…"])
    expect(separatorProblems(layout)).toEqual([])
  })

  it("starts a row's menu on the reason when there is no Edit above it", async () => {
    // A deleted file has nothing to edit.
    mockState = withFiles([], [["gone.ts", "D"]])
    driveElsewhere()
    render(<ChangedFiles />)
    fireEvent.click(screen.getByLabelText("Actions for gone.ts"))
    const layout = menuLayout(await screen.findByRole("menu"))
    expect(layout[0]).toBe(`reason: ${OTHER}`)
    expect(separatorProblems(layout)).toEqual([])
  })

  // The folded editor has no reason of its own here, so the git reason sits over
  // the git items, set apart from the editor item above.
  it("puts the git reason over the git items, beneath the folded editor", async () => {
    const restore = headerWidth(120)
    try {
      mockState = withFiles([["staged.ts", "M"]], [])
      driveElsewhere()
      render(<ChangedFiles />)
      fireEvent.click(screen.getByLabelText("Changes actions"))
      const layout = menuLayout(await screen.findByRole("menu"))
      expect(layout).toEqual([
        "Open editor",
        "---",
        `reason: ${OTHER}`,
        "Commit…",
        "Push",
        "Pull",
        "Refresh changes",
        "---",
        "Hide Changes pane",
      ])
      expect(separatorProblems(layout)).toEqual([])
    } finally {
      restore()
    }
  })

  it("starts the unfolded header menu on the git reason, set apart from the git items", async () => {
    mockState = withFiles([["staged.ts", "M"]], [])
    driveElsewhere()
    render(<ChangedFiles />)
    fireEvent.click(screen.getByLabelText("Changes actions"))
    const layout = menuLayout(await screen.findByRole("menu"))
    expect(layout.slice(0, 3)).toEqual([`reason: ${OTHER}`, "---", "Commit…"])
    expect(separatorProblems(layout)).toEqual([])
  })

  // Two causes grey Commit: the row's reason wins, and the nothing-staged
  // sentence is not said beside it.
  it("says nothing is staged beneath Commit, and gives way to the row's reason", async () => {
    const NOTHING = "Nothing is staged yet. Stage a file to commit it."
    mockState = withFiles([], [["a.ts", "M"]])
    const first = render(<ChangedFiles />)
    fireEvent.click(screen.getByLabelText("Changes actions"))
    const layout = menuLayout(await screen.findByRole("menu"))
    expect(layout.slice(0, 2)).toEqual(["Commit…", `reason: ${NOTHING}`])
    const commit = itemOf(within(screen.getByRole("menu")), "Commit…")
    expect(commit.getAttribute("aria-disabled")).toBe("true")
    expect(reasonOf(commit)).toBe(NOTHING)
    first.unmount()
    cleanup()

    mockState = withFiles([["staged.ts", "M"]], [])
    render(<ChangedFiles />)
    fireEvent.click(screen.getByLabelText("Changes actions"))
    const enabled = menuLayout(await screen.findByRole("menu"))
    expect(enabled).not.toContain(`reason: ${NOTHING}`)
    expect(itemOf(within(screen.getByRole("menu")), "Commit…").hasAttribute("aria-describedby")).toBe(false)
    cleanup()

    mockState = withFiles([], [["a.ts", "M"]])
    driveElsewhere()
    render(<ChangedFiles />)
    fireEvent.click(screen.getByLabelText("Changes actions"))
    const both = menuLayout(await screen.findByRole("menu"))
    expect(both).not.toContain(`reason: ${NOTHING}`)
    expect(reasonOf(itemOf(within(screen.getByRole("menu")), "Commit…"))).toBe(OTHER)
  })

  it("greys out the selection's verbs but keeps selecting", () => {
    mockState = withFiles([["staged.ts", "M"]], [["a.ts", "M"], ["b.ts", "M"]])
    driveElsewhere()
    render(<ChangedFiles />)
    check("a.ts")
    check("staged.ts")
    const menu = selectionMenu()
    for (const name of ["Stage 1", "Unstage 1", "Discard 1…"]) {
      const item = menu.getByRole("menuitem", { name })
      expect(item.getAttribute("aria-disabled"), name).toBe("true")
      expect(reasonOf(item), name).toBe(OTHER)
    }
    expect(menu.getAllByText(OTHER)).toHaveLength(1)
    const selectAll = menu.getByRole("menuitem", { name: /^Select all/ })
    expect(selectAll.getAttribute("aria-disabled")).not.toBe("true")
  })

  it("gives the writes back the moment this page takes over, and takes them on losing it", async () => {
    mockState = withFiles([], [["a.ts", "M"]])
    driveElsewhere()
    render(<ChangedFiles />)
    takeOver()
    fireEvent.click(screen.getByLabelText("Actions for a.ts"))
    let menu = within(await screen.findByRole("menu"))
    expect(itemOf(menu, "Stage").getAttribute("aria-disabled")).not.toBe("true")
    fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" })
    await waitFor(() => expect(screen.queryByRole("menu")).toBeNull())

    driveElsewhere()
    fireEvent.click(screen.getByLabelText("Actions for a.ts"))
    menu = within(await screen.findByRole("menu"))
    expect(itemOf(menu, "Stage").getAttribute("aria-disabled")).toBe("true")
  })

  // A race the page lost: the server's sentence is what the person reads.
  it("shows the server's refusal of a stage in its own words", async () => {
    mockState = withFiles([], [["a.ts", "M"]])
    stageOne.mockRejectedValueOnce(
      new Error("Pixel 9 is driving this agent, so this page cannot change its files."),
    )
    render(<ChangedFiles />)
    fireEvent.click(screen.getByLabelText("Actions for a.ts"))
    const menu = within(await screen.findByRole("menu"))
    fireEvent.click(menu.getByText("Stage"))
    await vi.waitFor(() =>
      expect(notifyError).toHaveBeenCalledWith(
        "Pixel 9 is driving this agent, so this page cannot change its files.",
      ),
    )
    expect(notifySuccess).not.toHaveBeenCalled()
  })
})

describe("the Changes pane's subscription to the store", () => {
  it("does not re-render for a store change that moves nothing it shows", () => {
    mockState = withFiles([["staged.ts", "M"]], [["a.ts", "M"]])
    let commits = 0
    render(
      <Profiler id="changes" onRender={() => void (commits += 1)}>
        <ChangedFiles />
      </Profiler>,
    )
    const before = commits

    mockState = { ...mockState }
    publishMockState()

    expect(commits).toBe(before)
  })
})

describe("the Changes pane's read-error states", () => {
  it("renders in-the-way, refused, and fault in their own places with chips", () => {
    const deleting: Prose = ["Agent ", chip("worker"), " is being deleted."]
    mockState = {
      selectedSessionId: "s1",
      changes: {
        ...loadedChanges(),
        phase: "error",
        error: deleting,
        errorKind: "in-the-way",
      },
    } as unknown as DuxState
    render(<ChangedFiles />)
    expect(screen.getByText("No changes to show")).toBeTruthy()
    expect(screen.getByText("worker").closest("code")).toBeTruthy()
    expect(
      screen.getByText((_, el) => el?.textContent === "Agent worker is being deleted."),
    ).toBeTruthy()
    expect(screen.queryByRole("button", { name: "Refresh" })).toBeNull()

    const quiet: Prose = [chip("~/plain"), " is not a git repository."]
    mockState = {
      selectedSessionId: "s1",
      changes: {
        ...loadedChanges(),
        phase: "error",
        error: quiet,
        errorKind: "refused",
      },
    } as unknown as DuxState
    publishMockState()
    expect(screen.getByText("No changes to show")).toBeTruthy()
    expect(screen.getByText("~/plain").closest("code")).toBeTruthy()
    expect(
      screen.getByText((_, el) => el?.textContent === "~/plain is not a git repository."),
    ).toBeTruthy()
    expect(screen.queryByRole("button", { name: "Refresh" })).toBeNull()

    const fault: Prose = ["The side must be ", chip("staged"), " or ", chip("unstaged"), "."]
    mockState = {
      selectedSessionId: "s1",
      changes: {
        ...loadedChanges(),
        phase: "error",
        error: fault,
        errorKind: "fault",
      },
    } as unknown as DuxState
    publishMockState()
    expect(screen.getByText("Couldn't load changes")).toBeTruthy()
    expect(screen.getByText("staged").closest("code")).toBeTruthy()
    expect(screen.queryByRole("button", { name: "Refresh" })).toBeNull()
  })
})
