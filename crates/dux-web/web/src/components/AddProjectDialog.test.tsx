// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react"

import { ReplyError, answerRead } from "@/lib/jsonRequest"
import { chip } from "@/lib/prose"
import type { ConfirmAnswer, DuxState } from "@/lib/store"
import { deferred, walkConfirmAnswers, walkLateMade } from "@/test/confirmWaits"

const successes: string[] = []
const errors: unknown[] = []
vi.mock("@/lib/notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/notify")>()
  return {
    ...actual,
    notifySuccess: (...args: Parameters<typeof actual.notifySuccess>) => {
      successes.push(actual.noticeText(args[0]))
    },
    notifyError: (...args: Parameters<typeof actual.notifyError>) => {
      errors.push(args[0])
    },
  }
})

// Mock the store module: `useDux` reads seeded state, and every action the
// dialog can fire is a spy so the test asserts routing without booting the
// real store (which fetches at import).
let mockState: DuxState
const inspectProjectPath = vi.fn()
const browseDir = vi.fn()
const addProject = vi.fn()
const addProjectCheckoutDefault = vi.fn()
const addProjectCreateInitialCommit = vi.fn()
const initProject = vi.fn()
const closeAddProject = vi.fn()
vi.mock("@/lib/store", () => ({
  useDux: () => mockState,
  inspectProjectPath: (...a: unknown[]) => inspectProjectPath(...a),
  browseDir: (...a: unknown[]) => browseDir(...a),
  addProject: (...a: unknown[]) => addProject(...a),
  addProjectCheckoutDefault: (...a: unknown[]) =>
    addProjectCheckoutDefault(...a),
  addProjectCreateInitialCommit: (...a: unknown[]) =>
    addProjectCreateInitialCommit(...a),
  initProject: (...a: unknown[]) => initProject(...a),
  closeAddProject: () => closeAddProject(),
}))
const mkdir = vi.fn()
vi.mock("@/lib/browseApi", () => ({
  browseApi: { mkdir: (...a: unknown[]) => mkdir(...a) },
}))

import { AddProjectDialog } from "@/components/AddProjectDialog"

function seed(overrides: Partial<DuxState> = {}) {
  mockState = {
    addProjectOpen: true,
    addProjectIntent: "add",
    browsePath: "/home/u/notes",
    browseEntries: [
      {
        path: "/home/u/notes/sub",
        label: "sub/",
        is_git_repo: false,
        is_parent: false,
      },
    ],
    browseLoading: false,
    projectPathInspection: null,
    ...overrides,
  } as unknown as DuxState
}

const plainInspection = (path: string) => ({
  path,
  kind: "plain" as const,
  repoRoot: null,
  gitignoreCandidates: ["node_modules"],
  currentBranch: null,
  warning: null,
  hasCommits: false,
  error: null,
  loading: false,
})

afterEach(() => cleanup())
beforeEach(() => {
  vi.clearAllMocks()
  successes.length = 0
  errors.length = 0
})

describe("AddProjectDialog picker", () => {
  it("keeps the footer disabled until an explicit selection exists", () => {
    // The primary button must never act on wherever the user happens to be
    // standing (the rejected location-driven design).
    seed()
    render(<AddProjectDialog />)
    const buttons = screen.getAllByRole("button")
    const primary = buttons.find((b) => b.textContent === "Add project")!
    expect(primary).toBeTruthy()
    expect(primary.hasAttribute("disabled")).toBe(true)
  })

  it("pins a Use-this-folder row that selects the browse path and fires inspect", () => {
    seed()
    render(<AddProjectDialog />)
    const pinned = screen.getByText("Use this folder").closest("button")!
    fireEvent.click(pinned)
    expect(inspectProjectPath).toHaveBeenCalledWith("/home/u/notes")
    // Selecting opens the footer (project-name field), and the target path is
    // echoed there as a read-only field. Both the header and the footer now
    // render the path in a field, so it appears more than once by display
    // value (proving the footer echo showed up, not just the header).
    expect(screen.getByRole("textbox", { name: "Project name (optional)" })).toBeTruthy()
    expect(
      screen.getAllByDisplayValue("/home/u/notes").length,
    ).toBeGreaterThan(1)
  })

  it("shows the current path in a read-only, copyable field, not a nowrap span", () => {
    // Long paths must not stretch the dialog: the current directory renders in
    // a read-only input (scrollable and selectable so it can be copied) rather
    // than a truncating span that widened the modal.
    seed()
    render(<AddProjectDialog />)
    const field = screen.getByDisplayValue("/home/u/notes") as HTMLInputElement
    expect(field.tagName).toBe("INPUT")
    expect(field.readOnly).toBe(true)
  })

  // The chosen path's line sits in a column, where a flex basis is a height: a
  // 14rem basis drew a one-line path as a box 224px tall. jsdom computes no
  // Tailwind, so the classes that size it along the column are what is pinned.
  it("draws the chosen path's line as tall as its text, while the browse path still shares its row", () => {
    seed()
    render(<AddProjectDialog />)
    fireEvent.click(screen.getByText("Use this folder").closest("button")!)
    const [browse, chosen] = screen.getAllByDisplayValue("/home/u/notes")
    // The sizing sits on the box around the field, the item of the row or column.
    const sizing = (el: HTMLElement) =>
      Array.from(el.closest("[data-form-layout]")!.parentElement!.classList).filter((c) => /^(basis-|flex-1$|grow)/.test(c))
    expect(sizing(chosen)).toEqual([])
    expect(sizing(browse)).toEqual(["flex-1", "basis-56"])
  })

  it("names the target folder on the pinned row as the name chip", () => {
    // The commit action is a verb and the current folder's basename, a name
    // in a modal and so the shared chip, not the full path.
    seed()
    render(<AddProjectDialog />)
    const pinned = screen.getByText("Use this folder").closest("button")!
    // The pill node renders ONLY the basename ("notes"), and the pinned row
    // never shows the full path. Scoping to the basename text node (not a
    // substring of the whole row) is what proves baseName ran: were it to
    // return the full path, this exact-text lookup would miss and the
    // full-path guard below would trip.
    expect(within(pinned).getByText("notes").tagName).toBe("CODE")
    expect(pinned.textContent).not.toContain("/home/u")
  })

  it("renders a parent entry as an 'Up to' action with the up glyph, not a folder row", () => {
    // The parent's basename ("alice") is deliberately NOT a substring of the
    // parent path elsewhere in the row, so matching the basename text node
    // proves baseName produced it rather than the full path leaking through.
    seed({
      browseEntries: [
        {
          path: "/home/alice",
          label: "../",
          is_git_repo: false,
          is_parent: true,
        },
        {
          path: "/home/alice/notes/repo",
          label: "repo",
          is_git_repo: true,
          is_parent: false,
        },
      ] as unknown as DuxState["browseEntries"],
    })
    render(<AddProjectDialog />)

    // The parent row reads "Up to <basename>" with the up glyph rather than the
    // plain "../" label, and the basename rides the same shared FolderPill as
    // the pinned row (a folder glyph inside the chip). It deliberately shows NO
    // path (the header field is authoritative), so the full parent path must not
    // appear anywhere in the row.
    const upRow = screen.getByText("Up to").closest("button")!
    expect(within(upRow).getByText("alice")).toBeTruthy()
    expect(upRow.textContent).not.toContain("/home/alice")
    expect(upRow.querySelector("svg.lucide-corner-left-up")).toBeTruthy()
    expect(upRow.querySelector("svg.lucide-folder")).toBeTruthy()
    expect(screen.queryByText("../")).toBeNull()

    const repoRow = screen.getByText("repo").closest("button")!
    expect(repoRow.textContent).toContain("git")
  })

  it("does not repeat the path on a parent row that points at the filesystem root", () => {
    // The parent row shows no path, so a root parent renders "Up to /" from
    // just the basename (baseName("/") === "/"), never a doubled "/ /".
    seed({
      browseEntries: [
        {
          path: "/",
          label: "../",
          is_git_repo: false,
          is_parent: true,
        },
      ] as unknown as DuxState["browseEntries"],
    })
    render(<AddProjectDialog />)
    const upRow = screen.getByText("Up to").closest("button")!
    expect(within(upRow).getAllByText("/")).toHaveLength(1)
  })

  it("renders the pinned row FIRST, above the server-supplied entries", () => {
    seed()
    render(<AddProjectDialog />)
    // The dialog renders in a portal, so query the whole document.
    const rows = Array.from(document.body.querySelectorAll("button")).filter(
      (b) =>
        b.textContent?.includes("Use this folder") ||
        b.textContent?.includes("sub/"),
    )
    expect(rows[0].textContent).toContain("Use this folder")
  })

  it("offers Initialize Repository & Add once inspection resolves plain, and routes to initProject", () => {
    seed({
      projectPathInspection: plainInspection(
        "/home/u/notes",
      ) as unknown as DuxState["projectPathInspection"],
    })
    const { rerender } = render(<AddProjectDialog />)
    fireEvent.click(screen.getByText("Use this folder").closest("button")!)
    rerender(<AddProjectDialog />)

    expect(
      screen.getByText("This folder is not a git repository."),
    ).toBeTruthy()
    expect(screen.getByText("node_modules", { selector: "code" })).toBeTruthy()

    const primary = screen
      .getAllByRole("button")
      .find((b) => b.textContent === "Initialize Repository & Add")!
    expect(primary.hasAttribute("disabled")).toBe(false)
    fireEvent.click(primary)
    expect(initProject).toHaveBeenCalledWith("/home/u/notes", "")
    expect(closeAddProject).toHaveBeenCalled()
  })

  it("blocks a repo subdirectory: disabled footer plus the root-naming panel", () => {
    seed({
      projectPathInspection: {
        ...plainInspection("/home/u/notes"),
        kind: "repo_subdir",
        repoRoot: "/home/u",
        gitignoreCandidates: [],
        hasCommits: true,
      } as unknown as DuxState["projectPathInspection"],
    })
    const { rerender } = render(<AddProjectDialog />)
    fireEvent.click(screen.getByText("Use this folder").closest("button")!)
    rerender(<AddProjectDialog />)

    const blocked = screen.getByText(/This folder is inside the git repository at/)
    expect(blocked.textContent).toBe(
      "This folder is inside the git repository at /home/u. Add that repository instead.",
    )
    expect(within(blocked).getByText("/home/u", { selector: "code" })).toBeTruthy()
    const primary = screen
      .getAllByRole("button")
      .find((b) => b.textContent === "Add project")!
    expect(primary.hasAttribute("disabled")).toBe(true)
    fireEvent.click(primary)
    expect(initProject).not.toHaveBeenCalled()
    expect(addProject).not.toHaveBeenCalled()
  })

  it("navigates (not selects) on a plain-folder row", () => {
    seed()
    render(<AddProjectDialog />)
    fireEvent.click(screen.getByText("sub/").closest("button")!)
    expect(browseDir).toHaveBeenCalledWith("/home/u/notes/sub")
    expect(inspectProjectPath).not.toHaveBeenCalled()
  })

  it("navigates INTO a git-repo row too, not selects it (TUI parity)", () => {
    // Parity with the TUI: a git repo is not a dead end. Clicking it browses in
    // (so you can reach its subfolders), and selection happens only via the
    // pinned "Use this folder" row, never by clicking a git row.
    seed({
      browseEntries: [
        {
          path: "/home/u/notes/my-app",
          label: "my-app",
          is_git_repo: true,
          is_parent: false,
        },
      ] as unknown as DuxState["browseEntries"],
    })
    render(<AddProjectDialog />)
    fireEvent.click(screen.getByText("my-app").closest("button")!)
    expect(browseDir).toHaveBeenCalledWith("/home/u/notes/my-app")
    expect(inspectProjectPath).not.toHaveBeenCalled()
  })

  it("shows the init hint only for the init intent", () => {
    seed({ addProjectIntent: "init" })
    const { unmount } = render(<AddProjectDialog />)
    expect(
      screen.getByText(/dux will\s+initialize a git repository/i),
    ).toBeTruthy()
    unmount()

    // The "only" half: the plain add intent must NOT render the hint, or the
    // intent conditional could be dropped (hint rendered unconditionally)
    // without any test noticing.
    seed({ addProjectIntent: "add" })
    render(<AddProjectDialog />)
    expect(
      screen.queryByText(/dux will\s+initialize a git repository/i),
    ).toBeNull()
  })

  it("labels the project name, and names the folder boxes and the new folder's name for a screen reader", () => {
    seed()
    render(<AddProjectDialog />)
    expect((screen.getByRole("textbox", { name: "Current folder" }) as HTMLInputElement).value).toBe("/home/u/notes")
    fireEvent.click(screen.getByText("Use this folder").closest("button")!)
    const name = screen.getByRole("textbox", { name: "Project name (optional)" }) as HTMLInputElement
    expect((screen.getByText(/^Project name/, { selector: "label" }) as HTMLLabelElement).control).toBe(name)
    expect(name.placeholder).toBe("")
    const chosen = screen.getByRole("textbox", { name: "Chosen folder" }) as HTMLInputElement
    expect(chosen.value).toBe("/home/u/notes")
    // A read-out of the choice made above, announced as read only and out of the tab order,
    // so the one box a person fills in is the project name.
    expect(chosen.readOnly).toBe(true)
    expect(chosen.tabIndex).toBe(-1)
    // The line has no label of its own, so the sentence above it says what it shows.
    const sentence = screen.getByText("The project is added from this folder.")
    expect((chosen.getAttribute("aria-describedby") ?? "").split(/\s+/)).toEqual([sentence.id])
    expect(Boolean(sentence.compareDocumentPosition(chosen) & Node.DOCUMENT_POSITION_FOLLOWING)).toBe(true)
    const newFolder = screen.getByRole("button", { name: /new folder/i })
    // A standard button: outlined at rest.
    expect(newFolder.className.split(" ")).toContain("border-border")
    fireEvent.click(newFolder)
    expect(screen.getByRole("textbox", { name: "New folder name" })).toBeTruthy()
  })

  it("Escape in the New-folder editor cancels the editor without closing the dialog", () => {
    // base-ui's dialog dismiss listens for Escape at the document level and
    // ignores defaultPrevented; without stopPropagation the Escape meant for
    // the inline editor dismisses the whole picker.
    seed()
    render(<AddProjectDialog />)
    fireEvent.click(screen.getByRole("button", { name: /new folder/i }))
    const input = screen.getByPlaceholderText("Folder name")
    fireEvent.change(input, { target: { value: "drafts" } })
    fireEvent.keyDown(input, { key: "Escape" })

    expect(closeAddProject).not.toHaveBeenCalled()
    expect(screen.queryByPlaceholderText("Folder name")).toBeNull()
    expect(screen.getByRole("button", { name: /new folder/i })).toBeTruthy()
  })
})

describe("AddProjectDialog new-folder step", () => {
  it("draws the step's Cancel as an outlined button", () => {
    seed()
    render(<AddProjectDialog />)
    fireEvent.click(screen.getByRole("button", { name: /new folder/i }))
    // The nearest ancestor of the folder name's box that holds a Cancel is its own toolbar.
    let bar: HTMLElement | null = screen.getByPlaceholderText("Folder name")
    while (bar && within(bar).queryAllByRole("button", { name: "Cancel" }).length === 0) bar = bar.parentElement
    const cancel = within(bar!).getByRole("button", { name: "Cancel" })
    expect(cancel.className.split(/\s+/)).toContain("border-border")
  })
})

describe("AddProjectDialog non-default branch", () => {
  const onFeature = (path: string) => ({
    path,
    kind: "repo" as const,
    repoRoot: null,
    gitignoreCandidates: [],
    currentBranch: "feature",
    warning: { kind: "known" as const, default_branch: "main" },
    hasCommits: true,
    error: null,
    loading: false,
  })

  it("names the branch new worktrees start from, following the checkout box", () => {
    seed({
      projectPathInspection: onFeature("/home/u/notes"),
    } as Partial<DuxState>)
    render(<AddProjectDialog />)
    fireEvent.click(screen.getByText("Use this folder").closest("button")!)

    const headline = screen.getByText(/This repository is on branch/)
    expect(
      [...headline.querySelectorAll("code")].map((c) => c.textContent),
    ).toEqual(["feature", "main"])

    const label = screen.getByRole("checkbox").parentElement!.querySelector("label")!
    expect(label.textContent).toBe("Check out main before adding")
    expect(within(label).getByText("main", { selector: "code" })).toBeTruthy()

    // Ticked by default: the default branch, and nothing to warn about.
    const note = () => screen.getByText(/New worktrees will branch from/)
    expect(note().textContent).toBe("New worktrees will branch from main.")
    expect(within(note()).getByText("main", { selector: "code" })).toBeTruthy()
    expect(note().getAttribute("data-tone")).toBe("neutral")

    fireEvent.click(screen.getByRole("checkbox"))

    expect(note().textContent).toBe("New worktrees will branch from feature.")
    expect(
      within(note()).getByText("feature", { selector: "code" }),
    ).toBeTruthy()
    expect(note().getAttribute("data-tone")).toBe("warning")
  })
})

describe("AddProjectDialog waits for dux", () => {
  const onMain = (path: string) => ({
    path,
    kind: "repo" as const,
    repoRoot: null,
    gitignoreCandidates: [],
    currentBranch: "main",
    warning: null,
    hasCommits: true,
    error: null,
    loading: false,
  })

  it("loads Add project until dux answers, keeps dux's refusal and the name, and closes once dux took it", async () => {
    seed({
      projectPathInspection: onMain("/home/u/notes") as unknown as DuxState["projectPathInspection"],
    })
    const { rerender } = render(<AddProjectDialog />)
    fireEvent.click(screen.getByText("Use this folder").closest("button")!)
    rerender(<AddProjectDialog />)
    const nameBox = screen.getByRole("textbox", { name: /Project name/ }) as HTMLInputElement
    fireEvent.change(nameBox, { target: { value: "notes" } })
    await walkConfirmAnswers({
      confirm: "Add project",
      send: addProject,
      closed: closeAddProject,
      kept: () => expect(nameBox.value).toBe("notes"),
    })
    expect(addProject).toHaveBeenLastCalledWith("/home/u/notes", "notes")
  })

  it("lets nothing change the folder while dux has the add, and confirms an add dux took after the person left", async () => {
    seed({
      projectPathInspection: onMain("/home/u/notes") as unknown as DuxState["projectPathInspection"],
    })
    const { rerender } = render(<AddProjectDialog />)
    fireEvent.click(screen.getByText("Use this folder").closest("button")!)
    rerender(<AddProjectDialog />)
    const held = deferred<ConfirmAnswer>()
    addProject.mockReturnValueOnce(held.promise)
    fireEvent.click(screen.getByRole("button", { name: "Add project" }))
    expect(addProject).toHaveBeenCalledTimes(1)

    // A browser sends no press to a control that is unavailable.
    const controls = [
      screen.getByText("sub/").closest("button")!,
      screen.getByText("Use this folder").closest("button")!,
      screen.getByRole("button", { name: /new folder/i }),
      screen.getByRole("textbox", { name: /Project name/ }),
    ]
    for (const control of controls) expect(control.matches(":disabled")).toBe(true)
    expect(screen.getByRole("button", { name: "Cancel" }).matches(":disabled")).toBe(false)

    mockState = { ...mockState, addProjectOpen: false }
    rerender(<AddProjectDialog />)
    await act(async () => held.resolve({ kind: "went", made: ["dux added the project ", chip("notes"), "."] }))
    expect(successes).toEqual(["dux added the project notes."])
  })

  it("closes on dux's late answer that it added the project when the person changed nothing after the app stopped waiting", async () => {
    seed({
      projectPathInspection: onMain("/home/u/notes") as unknown as DuxState["projectPathInspection"],
    })
    const { rerender } = render(<AddProjectDialog />)
    fireEvent.click(screen.getByText("Use this folder").closest("button")!)
    rerender(<AddProjectDialog />)
    await walkLateMade({ confirm: "Add project", send: addProject, closed: closeAddProject })
  })

  it("stays as the person left it on dux's late answer that it added the project when they typed another name", async () => {
    seed({
      projectPathInspection: onMain("/home/u/notes") as unknown as DuxState["projectPathInspection"],
    })
    const { rerender } = render(<AddProjectDialog />)
    fireEvent.click(screen.getByText("Use this folder").closest("button")!)
    rerender(<AddProjectDialog />)
    const nameBox = screen.getByRole("textbox", { name: /Project name/ }) as HTMLInputElement
    await walkLateMade({
      confirm: "Add project",
      send: addProject,
      closed: closeAddProject,
      change: () => fireEvent.change(nameBox, { target: { value: "jottings" } }),
    })
    expect(nameBox.value).toBe("jottings")
  })

  it("leaves the checkout box as it was when it is pressed while dux has the add", () => {
    seed({
      projectPathInspection: {
        ...onMain("/home/u/notes"),
        currentBranch: "feature",
        warning: { kind: "known" as const, default_branch: "main" },
      } as unknown as DuxState["projectPathInspection"],
    })
    const { rerender } = render(<AddProjectDialog />)
    fireEvent.click(screen.getByText("Use this folder").closest("button")!)
    rerender(<AddProjectDialog />)
    const box = screen.getByRole("checkbox", { name: /Check out main/ })
    // Unticked, the add is a plain one, which waits for dux.
    fireEvent.click(box)
    addProject.mockReturnValueOnce(deferred<ConfirmAnswer>().promise)
    fireEvent.click(screen.getByRole("button", { name: "Add Anyway" }))
    expect(addProject).toHaveBeenCalledTimes(1)
    fireEvent.click(box)
    expect(box.getAttribute("aria-checked")).toBe("false")
  })

  it("stays as the person left it on dux's late answer that it added the project when they ticked the checkout box alone", async () => {
    seed({
      projectPathInspection: {
        ...onMain("/home/u/notes"),
        currentBranch: "feature",
        warning: { kind: "known" as const, default_branch: "main" },
      } as unknown as DuxState["projectPathInspection"],
    })
    const { rerender } = render(<AddProjectDialog />)
    fireEvent.click(screen.getByText("Use this folder").closest("button")!)
    rerender(<AddProjectDialog />)
    const box = screen.getByRole("checkbox", { name: /Check out main/ })
    // Unticked, the add is a plain one, which waits for dux.
    fireEvent.click(box)
    await walkLateMade({
      confirm: "Add Anyway",
      send: addProject,
      closed: closeAddProject,
      change: () => fireEvent.click(box),
    })
    expect(box.getAttribute("aria-checked")).toBe("true")
  })

  it("loads the new folder's Create until dux answers, and keeps dux's refusal and the name by the field", async () => {
    let refuse: (e: unknown) => void = () => {}
    mkdir.mockReturnValueOnce(new Promise((_resolve, reject) => (refuse = reject)))
    seed()
    render(<AddProjectDialog />)
    fireEvent.click(screen.getByRole("button", { name: /new folder/i }))
    const input = screen.getByPlaceholderText("Folder name") as HTMLInputElement
    fireEvent.change(input, { target: { value: "drafts" } })
    const create = screen.getByRole("button", { name: "Create" })
    fireEvent.click(create)
    expect(create.getAttribute("aria-busy")).toBe("true")
    fireEvent.click(create)
    expect(mkdir).toHaveBeenCalledTimes(1)

    const sentence = ["A folder named ", chip("drafts"), " is already there."]
    await act(async () => {
      refuse(
        new ReplyError("A folder named drafts is already there.", 422, {
          ...answerRead(null),
          kind: "wrong",
          reason: "refused",
          said: sentence,
        }),
      )
    })
    const said = await vi.waitFor(() => screen.getByRole("alert"))
    expect(said.textContent).toBe("A folder named drafts is already there.")
    expect(said.querySelector("code")?.textContent).toBe("drafts")
    const icon = said.querySelector("svg")
    expect(icon?.getAttribute("class")).toContain("lucide-circle-alert")
    expect(icon?.getAttribute("aria-hidden")).toBe("true")
    expect(input.getAttribute("aria-invalid")).toBeNull()
    const describedBy = (input.getAttribute("aria-describedby") ?? "").split(/\s+/)
    expect(describedBy.map((id) => document.getElementById(id)?.textContent)).toContain(
      "A folder named drafts is already there.",
    )
    expect(input.value).toBe("drafts")
    expect(create.getAttribute("aria-busy")).toBeNull()
    expect(errors).toEqual([])
  })

  it("walks every mkdir failure kind in the dialog, keeping what was typed and blaming the field only for a bad name", async () => {
    seed()
    render(<AddProjectDialog />)
    fireEvent.click(screen.getByRole("button", { name: /new folder/i }))
    const input = screen.getByPlaceholderText("Folder name") as HTMLInputElement
    const create = screen.getByRole("button", { name: "Create" })
    fireEvent.change(input, { target: { value: "drafts" } })

    const cases = [
      {
        label: "folder already exists (422 refused)",
        error: new ReplyError(
          "A file or folder named drafts already exists there. Choose another name and try again.",
          422,
          {
            ...answerRead(null),
            kind: "wrong",
            reason: "refused",
            said: [
              "A file or folder named ",
              chip("drafts"),
              " already exists there. Choose another name and try again.",
            ],
          },
        ),
        expectedText:
          "A file or folder named drafts already exists there. Choose another name and try again.",
        expectedChip: "drafts",
        nameInvalid: false,
      },
      {
        label: "parent folder gone (404 unknown/folder)",
        error: new ReplyError(
          "The parent folder ~/notes no longer exists. Choose another folder and try again.",
          404,
          {
            ...answerRead(null),
            kind: "wrong",
            reason: "unknown",
            subject: "folder",
            said: [
              "The parent folder ",
              chip("~/notes"),
              " no longer exists. Choose another folder and try again.",
            ],
          },
        ),
        expectedText:
          "The parent folder ~/notes no longer exists. Choose another folder and try again.",
        expectedChip: "~/notes",
        nameInvalid: false,
      },
      {
        label: "disk failure (500 failed)",
        error: new ReplyError(
          "dux could not create the folder: permission denied. Check permissions and try again.",
          500,
          {
            ...answerRead(null),
            kind: "failed",
            reason: "failed",
            said: "dux could not create the folder: permission denied. Check permissions and try again.",
          },
        ),
        expectedText:
          "dux could not create the folder: permission denied. Check permissions and try again.",
        expectedChip: null,
        nameInvalid: false,
      },
      {
        label: "bad name (400 invalid, field name)",
        error: new ReplyError(
          ".. is reserved and cannot be used as a folder name. Choose another name and try again.",
          400,
          {
            ...answerRead(null),
            kind: "wrong",
            reason: "invalid",
            field: "name",
            said: [
              chip(".."),
              " is reserved and cannot be used as a folder name. Choose another name and try again.",
            ],
          },
        ),
        expectedText:
          ".. is reserved and cannot be used as a folder name. Choose another name and try again.",
        expectedChip: "..",
        nameInvalid: true,
      },
      {
        label: "bad parent (400 invalid, field parent)",
        error: new ReplyError(
          "The parent path must be absolute. Choose a folder and try again.",
          400,
          {
            ...answerRead(null),
            kind: "wrong",
            reason: "invalid",
            field: "parent",
            said: "The parent path must be absolute. Choose a folder and try again.",
          },
        ),
        expectedText: "The parent path must be absolute. Choose a folder and try again.",
        expectedChip: null,
        nameInvalid: false,
      },
    ] as const

    for (const c of cases) {
      let refuse: (e: unknown) => void = () => {}
      mkdir.mockReturnValueOnce(new Promise((_resolve, reject) => (refuse = reject)))
      fireEvent.click(create)
      expect(create.getAttribute("aria-busy"), c.label).toBe("true")
      await act(async () => {
        refuse(c.error)
      })
      const alert = await vi.waitFor(() => screen.getByRole("alert"))
      expect(alert.textContent, c.label).toBe(c.expectedText)
      if (c.expectedChip !== null) {
        expect(alert.querySelector("code")?.textContent, c.label).toBe(c.expectedChip)
      }
      expect(input.value, c.label).toBe("drafts")
      expect(input.getAttribute("aria-invalid"), c.label).toBe(c.nameInvalid ? "true" : null)
      expect(create.getAttribute("aria-busy"), c.label).toBeNull()
      expect(errors, c.label).toEqual([])
    }
  })

  it("shows dux's path inspection failure sentence with its path chip inside the dialog", () => {
    seed({
      browsePath: "/home/u/broken",
      projectPathInspection: {
        path: "/home/u/broken",
        kind: "repo",
        repoRoot: null,
        gitignoreCandidates: [],
        currentBranch: null,
        warning: null,
        hasCommits: true,
        error: ["dux could not inspect ", chip("/home/u/broken"), ": corrupt HEAD."],
        loading: false,
      },
    })
    render(<AddProjectDialog />)
    fireEvent.click(screen.getByRole("button", { name: /use this folder/i }))
    const alert = screen.getByRole("alert")
    expect(alert.textContent).toBe("dux could not inspect /home/u/broken: corrupt HEAD.")
    expect(alert.querySelector("code")?.textContent).toBe("/home/u/broken")
  })
})
