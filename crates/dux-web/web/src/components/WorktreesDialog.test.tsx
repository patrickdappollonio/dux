// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"
import type { ReactNode } from "react"

import { chip } from "@/lib/prose"
import type { ConfirmAnswer, DuxState } from "@/lib/store"
import type {
  LeftoverFolderView,
  PersonsWorktreeView,
  ProjectWorktreeEntryView,
} from "@/lib/types"
import { installBootStubs } from "@/test/bootStubs"
import { deferred, walkConfirmAnswers, walkFocusBack, walkLateMade } from "@/test/confirmWaits"
import { pointerRuleSelector } from "@/test/pointerRule"

// Override `useDux` so the dialog reads our seeded state, and spy the actions a
// test presses; the other store exports stay intact.
let mockState: DuxState
const openNewAgentPicker = vi.fn()
const deleteProjectWorktree = vi.fn()
const deleteLeftoverFolder = vi.fn()
const closeDeleteWorktree = vi.fn()
const closeDeleteLeftover = vi.fn()
const attachWorktree = vi.fn()
const closeAttachWorktree = vi.fn()
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    openNewAgentPicker: (...args: unknown[]) => openNewAgentPicker(...args),
    deleteProjectWorktree: (...args: unknown[]) => deleteProjectWorktree(...args),
    deleteLeftoverFolder: (...args: unknown[]) => deleteLeftoverFolder(...args),
    closeDeleteWorktree: () => closeDeleteWorktree(),
    closeDeleteLeftover: () => closeDeleteLeftover(),
    attachWorktree: (...args: unknown[]) => attachWorktree(...args),
    closeAttachWorktree: () => closeAttachWorktree(),
  }
})

// The real tooltip only mounts its popup into a portal on hover and needs a
// ResizeObserver, which jsdom lacks. Render its `content` inline instead so a
// test can assert what each row's tooltip is wired to reveal.
vi.mock("@/components/SimpleTooltip", () => ({
  SimpleTooltip: ({
    children,
    content,
  }: {
    children: ReactNode
    content: ReactNode
  }) => (
    <>
      {children}
      <div data-testid="tooltip-content">{content}</div>
    </>
  ),
}))

// The real store boots on import (localStorage + bootstrap fetch). jsdom doesn't
// provide those as bare globals, so stub them before the component loads.
installBootStubs()
const { WorktreesDialog } = await import("./WorktreesDialog")

// A path and branch long enough that both would overflow the fixed-width dialog
// without the truncation fix.
const LONG_PATH =
  "/home/user/projects/really-long-worktree-directory-name-that-overflows"
const LONG_BRANCH =
  "feature/some-really-long-branch-name-that-would-overflow-the-row"

function entry(
  overrides: Partial<ProjectWorktreeEntryView> = {},
): ProjectWorktreeEntryView {
  const row: ProjectWorktreeEntryView = {
    branch_name: LONG_BRANCH,
    worktree_path: LONG_PATH,
    branch: LONG_BRANCH,
    adoptable: true,
    removal: "offered",
    folder: "here",
    note: null,
    reason: null,
    dirty: false,
    agent_id: null,
    being_removed: false,
    in_use: null,
    maker: "dux",
    uncommitted_files: null,
    uncommitted_files_error: null,
    maker_doubt: null,
    ...overrides,
  }
  return row
}

function persons(overrides: Partial<PersonsWorktreeView> = {}): PersonsWorktreeView {
  return {
    worktree_path: "/srv/code/api-hotfix",
    worktree_label: "~/code/api-hotfix",
    branch_name: "hotfix/login",
    branch: "hotfix/login",
    agent_id: null,
    unavailable: null,
    maker_doubt: null,
    ...overrides,
  }
}

function seed(
  entries: ProjectWorktreeEntryView[],
  extra: Partial<DuxState> = {},
) {
  mockState = {
    attachWorktreeTarget: "p1",
    attachWorktreeEntries: entries,
    attachWorktreeLeftovers: [],
    attachWorktreePersons: [],
    attachWorktreeUnknown: [],
    attachWorktreeLoading: false,
    attachWorktreeFromPicker: false,
    deleteWorktreeTarget: null,
    deleteLeftoverTarget: null,
    spine: {
      projects: [{ id: "p1", name: "acme" }],
      sessions: [
        {
          id: "s1",
          title: "tidy-otter",
          workspace: { kind: "managed", project_id: "p1", branch_name: "held", initial_branch: "held", branch_provenance: "created", source_branch: "main", worktree_path: "/wt/held" },
        },
      ],
    },
    ...extra,
  } as unknown as DuxState
}

beforeEach(() => {
  installBootStubs()
  openNewAgentPicker.mockClear()
  deleteProjectWorktree.mockReset().mockResolvedValue({ kind: "went" })
  deleteLeftoverFolder.mockReset().mockResolvedValue({ kind: "went" })
  closeDeleteWorktree.mockClear()
  closeDeleteLeftover.mockClear()
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe("WorktreesDialog", () => {
  // The person's own worktrees are a group of their own: one that can take an
  // agent has one action, picking it, and no menu; one that cannot says why
  // and offers nothing.
  it("lists the person's own worktrees apart, each picked to start an agent or saying why not", () => {
    seed([entry({ worktree_path: "/wt/free", branch_name: "free" })], {
      attachWorktreePersons: [
        persons(),
        persons({
          worktree_path: "/srv/code/api-spike",
          worktree_label: "~/code/api-spike",
          branch_name: "spike",
          branch: "spike",
          agent_id: "s1",
          removal: "held",
          unavailable: { kind: "held_by_agent", name: "tidy-otter" },
        }),
        persons({
          worktree_path: "/srv/code/loose",
          worktree_label: "~/code/loose",
          branch_name: "detached 1a2b3c4",
          branch: null,
          unavailable: { kind: "no_branch" },
        }),
      ],
    } as Partial<DuxState>)
    render(<WorktreesDialog />)
    expect(screen.getByText("Your own worktrees")).toBeTruthy()
    // dux's free row keeps its menu; none of the person's rows has one.
    expect(screen.getAllByRole("button", { name: "Worktree actions" })).toHaveLength(1)
    expect(screen.getByRole("button", { name: /api-hotfix/ })).toBeTruthy()
    for (const unavailable of [/api-spike/, /loose/]) {
      expect(screen.queryByRole("button", { name: unavailable })).toBeNull()
    }
    const caption = (text: string) =>
      screen.getAllByText((_, el) => el?.tagName === "SPAN" && el.textContent === text)
    expect(caption("Agent tidy-otter already works in it.")[0].querySelector("code")?.textContent).toBe(
      "tidy-otter",
    )
    expect(caption("It has no branch checked out.").length).toBeGreaterThan(0)
    expect(screen.queryByText(/Delete worktree/)).toBeNull()
  })

  // The server never lists the project's own checkout among the person's
  // worktrees, so a project with only that has nothing here.
  it("shows the empty state for a project with no worktree to list", () => {
    seed([])
    render(<WorktreesDialog />)
    expect(screen.getByText("This project has no worktrees yet. Create an agent and one appears here.")).toBeTruthy()
    expect(screen.queryByText("Your own worktrees")).toBeNull()
  })

  // Every worktree dux cannot tell who made sits in one group, each saying
  // why; one the manager does not remove offers its path and nothing else.
  it("lists each worktree dux cannot tell who made with why, the ones it never removes included", () => {
    seed([
      entry({
        worktree_path: "/wt/free/inner",
        branch_name: "inner",
        branch: "inner",
        adoptable: false,
        maker: "unknown",
        maker_doubt: "in_dux_folder",
      }),
    ], {
      attachWorktreeUnknown: [
        persons({
          worktree_path: "/wt/acme/linked",
          worktree_label: "~/wt/acme/linked",
          branch_name: "linked",
          branch: "linked",
          unavailable: { kind: "maker_unknown", doubt: "through_link" },
          maker_doubt: "through_link",
        }),
      ],
    } as Partial<DuxState>)
    render(<WorktreesDialog />)
    expect(screen.getByText("dux cannot tell who made these")).toBeTruthy()
    for (const said of [
      "dux cannot tell who made it: it is in dux's own worktree folder, and dux has no record of making it.",
      "dux cannot tell who made it: it is reached through a link into or out of dux's own worktree folder.",
    ]) {
      expect(screen.getByText(said)).toBeTruthy()
    }
    expect(screen.queryByText(/no worktrees yet/)).toBeNull()
    expect(screen.queryByRole("button", { name: /linked/ })).toBeNull()
    expect(screen.getAllByRole("button", { name: "Worktree actions" })).toHaveLength(2)
  })

  it("cautions above Create agent that the worktree picked is the person's own, in the engine's words", () => {
    attachWorktree.mockReset().mockResolvedValue({ kind: "went" })
    seed([], {
      attachWorktreePersons: [persons()],
      spine: {
        projects: [{ id: "p1", name: "acme", startup_command: "make setup" }],
        sessions: [],
      },
    } as unknown as Partial<DuxState>)
    render(<WorktreesDialog />)
    expect(screen.queryByRole("note")).toBeNull()
    fireEvent.click(screen.getByRole("button", { name: /api-hotfix/ }))
    const caution = screen.getByTestId("persons-worktree-caution")
    expect(caution.getAttribute("role")).toBe("note")
    expect(caution.textContent).toBe(
      "Caution: Worktree /srv/code/api-hotfix and its branch hotfix/login are your own: dux did not create them and will not remove them. The agent works in the folder as it is, so anything else working there, such as another tool, an editor or an agent outside dux, would conflict with it. dux does not run the project's startup command in it; run the command yourself if the worktree needs it.",
    )
    expect([...caution.querySelectorAll("code")].map((c) => c.textContent)).toEqual([
      "/srv/code/api-hotfix",
      "hotfix/login",
    ])
    expect((screen.getByPlaceholderText("Display name") as HTMLInputElement).value).toBe(
      "api-hotfix",
    )
    fireEvent.click(screen.getByRole("button", { name: "Create agent" }))
    expect(attachWorktree).toHaveBeenCalledWith("p1", "/srv/code/api-hotfix", "api-hotfix")
  })

  async function unknownRowMenu(overrides: Partial<ProjectWorktreeEntryView>): Promise<string[]> {
    seed([
      entry({
        worktree_path: "/wt/free/inner",
        branch_name: "inner",
        branch: "inner",
        adoptable: false,
        maker: "unknown",
        uncommitted_files: 2,
        dirty: true,
        ...overrides,
      }),
    ])
    render(<WorktreesDialog />)
    fireEvent.click(screen.getByRole("button", { name: "Worktree actions" }))
    await screen.findByRole("menu")
    return screen.getAllByRole("menuitem").map((item) => item.textContent ?? "")
  }

  // dux cannot tell who made it: it is neither one of dux's to start an agent
  // in nor something in use, and the row says so; nothing holds it, so its
  // menu offers to remove it.
  it("lists a worktree whose maker dux cannot tell as such, never under In use", async () => {
    const menu = await unknownRowMenu({})
    expect(screen.queryByText("In use")).toBeNull()
    expect(screen.getByText("dux cannot tell who made these")).toBeTruthy()
    expect(screen.queryByRole("button", { name: /inner/ })).toBeNull()
    expect(menu).toEqual(["Copy path", "Delete worktree…"])
  })

  it("offers no removal of a worktree whose maker dux cannot tell while something uses it", async () => {
    const menu = await unknownRowMenu({ in_use: "In use: a terminal open in it.", removal: "held" })
    expect(screen.getByText("In use: a terminal open in it.")).toBeTruthy()
    expect(menu).toEqual(["Copy path"])
  })

  it("confirms removing a worktree whose maker dux cannot tell in the engine's words, keeping its branch", async () => {
    const target = entry({
      worktree_path: "/wt/free/inner",
      branch_name: "inner",
      branch: "inner",
      adoptable: false,
      maker: "unknown",
      uncommitted_files: 2,
      dirty: true,
    })
    seed([target], {
      deleteWorktreeTarget: { projectId: "p1", entry: target },
    } as unknown as Partial<DuxState>)
    render(<WorktreesDialog />)
    const said = screen.getByTestId("delete-worktree-confirm")
    expect(said.textContent).toBe(
      "Danger: dux cannot tell whether you or dux made the worktree at /wt/free/inner, so it may hold your work. It has 2 uncommitted files, and removing the worktree deletes them. Its branch inner is kept: dux deletes only branches it knows it created.",
    )
    expect(screen.queryByRole("checkbox", { hidden: true })).toBeNull()
    fireEvent.click(screen.getByRole("button", { name: "Delete worktree", hidden: true }))
    await vi.waitFor(() =>
      expect(deleteProjectWorktree).toHaveBeenCalledWith("p1", "/wt/free/inner", false, true),
    )
  })

  // A worktree dux made for another project sits under its own heading saying whose it
  // is, with no delete; one whose folder is gone says so and is removed from here.
  it("lists dux's worktrees this project does not remove apart, and a gone folder as removable", async () => {
    seed([
      entry({
        worktree_path: "/wt/other/theirs",
        branch_name: "theirs",
        adoptable: false,
        removal: "elsewhere",
        note: ["dux made it for project ", { name: "other", quoted: false }, ", so remove it from that project's worktrees."],
      }),
      entry({
        worktree_path: "/wt/acme/gone",
        branch_name: "gone",
        adoptable: false,
        removal: "offered",
        folder: "gone",
        note: ["Its folder is gone, so removing it only unregisters it from git."],
      }),
    ])
    render(<WorktreesDialog />)
    expect(screen.getByText("Made by dux, not removed here")).toBeTruthy()
    expect(screen.getByText("other", { selector: "code" })).toBeTruthy()
    expect(
      screen.getByText("Its folder is gone, so removing it only unregisters it from git."),
    ).toBeTruthy()
    expect(screen.queryByText("In use")).toBeNull()
    expect(screen.queryByRole("button", { name: /theirs|gone/ })).toBeNull()
    const menus = screen.getAllByRole("button", { name: "Worktree actions" })
    const items = async (menu: HTMLElement) => {
      fireEvent.click(menu)
      const open = await screen.findByRole("menu")
      const found = screen.getAllByRole("menuitem").map((item) => item.textContent ?? "")
      fireEvent.keyDown(open, { key: "Escape" })
      await vi.waitFor(() => expect(screen.queryByRole("menu")).toBeNull())
      return found
    }
    expect(await items(menus[0])).toEqual(["Copy path", "Delete worktree…"])
    expect(await items(menus[1])).toEqual(["Copy path"])
  })

  it("confirms only unregistering a worktree whose folder is gone, whoever made it, and keeps its branch", () => {
    for (const maker of ["unknown", "dux"] as const) {
      deleteProjectWorktree.mockReset()
      deleteProjectWorktree.mockResolvedValue({ ok: true })
      const target = entry({
        worktree_path: "/wt/acme/gone",
        branch_name: "gone",
        branch: "gone",
        adoptable: false,
        maker,
        folder: "gone",
      })
      seed([target], {
        deleteWorktreeTarget: { projectId: "p1", entry: target },
      } as unknown as Partial<DuxState>)
      render(<WorktreesDialog />)
      expect(screen.getByTestId("delete-worktree-confirm").textContent, maker).toBe(
        "Caution: The folder of the worktree at /wt/acme/gone is not there; it may be on a disk that is not mounted. Removing the worktree only unregisters it from git, deleting git's own entry for it; nothing in your folders is touched. Its branch gone stays.",
      )
      expect(screen.queryByRole("checkbox", { hidden: true }), maker).toBeNull()
      fireEvent.click(screen.getByRole("button", { name: "Delete worktree", hidden: true }))
      expect(deleteProjectWorktree, maker).toHaveBeenCalledWith(
        "p1",
        "/wt/acme/gone",
        false,
        maker === "unknown",
      )
      cleanup()
    }
  })

  it("is titled Worktrees and still offers adoption as a row action", () => {
    // One surface does both jobs: the dialog is the manager, and adopting is an
    // action on a row rather than the purpose of a separate dialog.
    seed([entry()])
    render(<WorktreesDialog />)
    expect(screen.getByRole("heading").textContent).toBe("Worktrees in acme")
    expect(screen.getByText("acme", { selector: "code" })).toBeTruthy()
    expect(screen.getByRole("button", { name: "Create agent" })).toBeTruthy()
  })

  it("truncates each row's branch and shows its path in full, wrapped", () => {
    seed([entry()])
    render(<WorktreesDialog />)
    // The stubbed tooltip renders its content inline too, so both strings
    // appear twice; the ROW's copy is the one carrying the class.
    const classed = (text: string, cls: string) =>
      screen.getAllByText(text).some((el) => el.className.split(" ").includes(cls))
    expect(classed(LONG_BRANCH, "truncate")).toBe(true)
    expect(classed(LONG_PATH, "break-all")).toBe(true)
    expect(classed(LONG_PATH, "truncate")).toBe(false)
  })

  it("marks a worktree with uncommitted changes and leaves a clean one unmarked", () => {
    seed([
      entry({ worktree_path: "/wt/clean", branch_name: "clean" }),
      entry({ worktree_path: "/wt/messy", branch_name: "messy", dirty: true }),
    ])
    render(<WorktreesDialog />)
    const marks = screen.getAllByText("Uncommitted changes")
    expect(marks.length).toBe(1)
  })

  it("gives an adoptable row a delete action and an attached row none", () => {
    // Deleting a worktree from under a live agent is how you get a broken
    // session, so the attached row points at the agent instead.
    seed([
      entry({ worktree_path: "/wt/free", branch_name: "free" }),
      entry({
        branch_name: "held",
        worktree_path: "/wt/held",
        adoptable: false,
        agent_id: "s1",
        removal: "held",
        reason: "Already has an agent.",
      }),
    ])
    render(<WorktreesDialog />)
    expect(screen.getAllByRole("button", { name: "Worktree actions" }).length).toBe(1)
    // And the attached row names the agent holding it.
    // The agent after the "Held by" label is a name, so it is the shared chip.
    const held = screen.getByText("tidy-otter", { selector: "code" })
    expect(held.parentElement?.textContent).toBe("Held by tidy-otter")
  })

  it("files a worktree its own agent holds under its agent, with no in-use line", () => {
    // The agent that owns a worktree is not something else using it.
    seed([
      entry({
        branch_name: "held",
        worktree_path: "/wt/held",
        adoptable: false,
        agent_id: "s1",
        removal: "held",
        reason: "Already has an agent.",
      }),
    ])
    render(<WorktreesDialog />)
    expect(screen.getByText("Already has an agent")).toBeTruthy()
    expect(screen.queryByText("In use")).toBeNull()
    expect(screen.queryByText(/^In use:/)).toBeNull()
  })

  it("says what else is using a worktree its agent holds, still under its agent", () => {
    seed([
      entry({
        branch_name: "held",
        worktree_path: "/wt/held",
        adoptable: false,
        agent_id: "s1",
        removal: "held",
        reason: "Already has an agent. In use: a terminal open in it.",
        in_use: "In use: a terminal open in it.",
      }),
    ])
    render(<WorktreesDialog />)
    expect(screen.getByText("Already has an agent")).toBeTruthy()
    // No section of its own: the agent holding it is the way to remove it.
    expect(screen.queryByText("In use")).toBeNull()
    const held = screen.getByText("tidy-otter", { selector: "code" })
    expect(held.parentElement?.textContent).toBe("Held by tidy-otter")
    expect(screen.getByText("In use: a terminal open in it.")).toBeTruthy()
  })

  it("labels a worktree whose agent was just deleted as being removed, with no delete", () => {
    // Its agent's delete is still letting the agent exit, so the folder is
    // neither free nor held: it is already going, and cannot go twice.
    seed([
      entry({ worktree_path: "/wt/free", branch_name: "free" }),
      entry({
        branch_name: "going",
        worktree_path: "/wt/going",
        adoptable: false,
        being_removed: true,
        removal: "held",
        reason: "Being removed: its agent was just deleted.",
      }),
    ])
    render(<WorktreesDialog />)
    expect(screen.getAllByRole("button", { name: "Worktree actions" }).length).toBe(1)
    expect(screen.getByText("Being removed")).toBeTruthy()
    expect(screen.queryByText("Already has an agent")).toBeNull()
  })

  it("REVIEW: does not file a worktree nothing but a stopping process holds under an agent", () => {
    // The server marks a folder busy (not adoptable, no agent, not being
    // removed) when something dux started is still running there, such as
    // the CLI of an agent deleted a moment ago with its worktree kept. No
    // agent holds it, so telling the user to "delete the agent holding it"
    // points at an agent that does not exist.
    seed([
      entry({
        branch_name: "busy",
        worktree_path: "/wt/busy",
        adoptable: false,
        removal: "held",
        agent_id: null,
        being_removed: false,
        reason: "In use: a process dux started there that is still stopping.",
      }),
    ])
    render(<WorktreesDialog />)
    expect(screen.queryByText("Already has an agent")).toBeNull()
    expect(
      screen.queryByText("To remove one of these, delete the agent holding it."),
    ).toBeNull()
    // It sits under its own heading, with what is using it on the row.
    expect(screen.getByText("In use")).toBeTruthy()
    expect(
      screen.getAllByText("In use: a process dux started there that is still stopping.")
        .length,
    ).toBeGreaterThan(0)
    expect(screen.queryByRole("button", { name: "Worktree actions" })).toBeNull()
  })

  it("names the branch, the full path and the loss in the delete confirmation", () => {
    seed([entry({ worktree_path: "/wt/messy", branch_name: "messy", dirty: true })], {
      deleteWorktreeTarget: {
        projectId: "p1",
        entry: entry({
          worktree_path: "/wt/messy",
          branch_name: "messy",
          dirty: true,
        }),
      },
    } as unknown as Partial<DuxState>)
    render(<WorktreesDialog />)
    const confirm = screen.getByTestId("delete-worktree-confirm")
    expect(confirm.textContent).toContain("messy")
    expect(confirm.textContent).toContain("/wt/messy")
    expect(confirm.textContent).toContain("cannot be undone")
    // Dirty is called out specifically, not generically.
    expect(confirm.textContent).toContain("uncommitted changes")
  })

  // The words, pinned.
  //
  // The TUI's worktree manager says the same sentences and pins them in its own
  // suite (`the_worktree_removal_copy_is_the_web_dialogs_copy` in render.rs).
  // The two dialogs are parallel implementations of one piece of copy, and
  // nothing but a test on each side keeps them in step: the TUI's drifted away
  // from this one immediately, silently, in the change that introduced it.
  it("says the sentences the TUI's worktree manager says", () => {
    const target = entry({
      worktree_path: "/wt/messy",
      branch_name: "messy",
      branch: "messy",
      dirty: true,
    })
    seed([target], {
      deleteWorktreeTarget: { projectId: "p1", entry: target },
    } as unknown as Partial<DuxState>)
    render(<WorktreesDialog />)

    expect(
      screen.getByRole("heading", {
        name: "Delete the worktree for messy?",
        hidden: true,
      }),
    ).toBeInstanceOf(HTMLElement)
    expect(
      screen.getAllByText("messy", { selector: "code" }).length,
    ).toBeGreaterThan(0)
    const confirm = screen.getByTestId("delete-worktree-confirm")
    expect(confirm.textContent).toContain(
      "will be removed from disk. This action cannot be undone: dux has no trash and removes the directory forcibly.",
    )
    expect(confirm.textContent).toContain(
      "This worktree has uncommitted changes, and they go with it. Nothing in there that is not committed exists anywhere else.",
    )
    expect(confirm.textContent).toContain(
      "will be deleted with it, forcibly. Any commits on it that are not merged anywhere else go too.",
    )
    expect(
      screen.getByRole("button", { name: "Delete worktree", hidden: true }),
    ).toBeInstanceOf(HTMLElement)
  })

  it("says there is no choice to make for a detached worktree", () => {
    const target = entry({
      worktree_path: "/wt/loose",
      branch_name: "detached 1a2b3c4",
      branch: null,
    })
    seed([target], {
      deleteWorktreeTarget: { projectId: "p1", entry: target },
    } as unknown as Partial<DuxState>)
    render(<WorktreesDialog />)
    expect(
      screen.getByTestId("delete-worktree-confirm").textContent,
    ).toContain(
      "This worktree is not on a branch, so there is no branch to keep or delete. Only the working directory is removed.",
    )
  })

  it("does not claim uncommitted work when the worktree is clean", () => {
    seed([entry({ worktree_path: "/wt/clean", branch_name: "clean" })], {
      deleteWorktreeTarget: {
        projectId: "p1",
        entry: entry({ worktree_path: "/wt/clean", branch_name: "clean" }),
      },
    } as unknown as Partial<DuxState>)
    render(<WorktreesDialog />)
    const confirm = screen.getByTestId("delete-worktree-confirm")
    expect(confirm.textContent).not.toContain("uncommitted changes")
    expect(confirm.textContent).toContain("cannot be undone")
  })

  // The confirm dialog opens ON TOP of the worktree list, and base-ui marks the
  // whole tree `aria-hidden` while two dialogs are stacked, so every role query
  // inside the confirmation needs `hidden: true`. The older confirm tests dodge
  // this by reading a testid instead.
  it("defaults the branch checkbox ON and deletes the branch with the worktree", () => {
    // This dialog already says the removal is forcible and has no trash, and
    // deleting the branch is what the user came for. The server still defaults
    // to false for a request that says nothing.
    const target = entry({ worktree_path: "/wt/messy", branch_name: "messy", branch: "messy" })
    seed([target], {
      deleteWorktreeTarget: { projectId: "p1", entry: target },
    } as unknown as Partial<DuxState>)
    render(<WorktreesDialog />)

    const box = screen.getByRole("checkbox", {
      name: /also delete the branch messy/i,
      hidden: true,
    })
    expect(box.getAttribute("aria-checked")).toBe("true")
    const confirm = screen.getByTestId("delete-worktree-confirm")
    expect(confirm.textContent).toContain("will be deleted")
    expect(confirm.textContent).not.toContain("is kept")

    fireEvent.click(screen.getByRole("button", { name: "Delete worktree", hidden: true }))
    expect(deleteProjectWorktree).toHaveBeenCalledWith("p1", "/wt/messy", true, false)
  })

  it("keeps the branch, and says so, once the checkbox is unticked", () => {
    const target = entry({ worktree_path: "/wt/messy", branch_name: "messy", branch: "messy" })
    seed([target], {
      deleteWorktreeTarget: { projectId: "p1", entry: target },
    } as unknown as Partial<DuxState>)
    render(<WorktreesDialog />)

    fireEvent.click(
      screen.getByRole("checkbox", {
        name: /also delete the branch messy/i,
        hidden: true,
      }),
    )

    const confirm = screen.getByTestId("delete-worktree-confirm")
    expect(confirm.textContent).toContain("is kept")
    fireEvent.click(screen.getByRole("button", { name: "Delete worktree", hidden: true }))
    expect(deleteProjectWorktree).toHaveBeenCalledWith("p1", "/wt/messy", false, false)
  })

  // The answer belongs to the worktree it was given for: a confirmation that
  // moves to another row before the last close finished starts at the default.
  it("starts the next worktree's confirmation at the default, whatever the last one was given", () => {
    const first = entry({ worktree_path: "/wt/messy", branch_name: "messy", branch: "messy" })
    const second = entry({ worktree_path: "/wt/tidy", branch_name: "tidy", branch: "tidy" })
    seed([first, second], {
      deleteWorktreeTarget: { projectId: "p1", entry: first },
    } as unknown as Partial<DuxState>)
    const { rerender } = render(<WorktreesDialog />)
    fireEvent.click(screen.getByRole("checkbox", { name: /also delete the branch messy/i, hidden: true }))
    seed([first, second], {
      deleteWorktreeTarget: { projectId: "p1", entry: second },
    } as unknown as Partial<DuxState>)
    rerender(<WorktreesDialog />)
    const box = screen.getByRole("checkbox", { name: /also delete the branch tidy/i, hidden: true })
    expect(box.getAttribute("aria-checked")).toBe("true")
    fireEvent.click(screen.getByRole("button", { name: "Delete worktree", hidden: true }))
    expect(deleteProjectWorktree).toHaveBeenCalledWith("p1", "/wt/tidy", true, false)
  })

  // The store names the project the dialog is about; a dialog that kept the
  // one it opened on would list one project's worktrees under another's name.
  it("follows the project the store names while it is open", () => {
    seed([entry()], {
      spine: {
        projects: [
          { id: "p1", name: "acme" },
          { id: "p2", name: "globex" },
        ],
        sessions: [],
      },
    } as unknown as Partial<DuxState>)
    const { rerender } = render(<WorktreesDialog />)
    expect(screen.getByRole("heading").textContent).toBe("Worktrees in acme")
    mockState = { ...mockState, attachWorktreeTarget: "p2" } as DuxState
    rerender(<WorktreesDialog />)
    expect(screen.getByRole("heading").textContent).toBe("Worktrees in globex")
  })

  it("says which provider the picked worktree's agent starts and warns when its command was not found", () => {
    const warned = {
      spine: { projects: [{ id: "p1", name: "acme", default_provider: "gone" }], sessions: [] },
      bootstrap: {
        provider_warnings: {
          gone: ["The command ", { name: "gone-cli" }, " is not installed or was not detected."],
        },
      },
    } as unknown as Partial<DuxState>
    seed([entry({ worktree_path: "/wt/acme-one" })], warned)
    const { unmount } = render(<WorktreesDialog />)
    expect(screen.queryByText(/Starts/)).toBeNull()
    fireEvent.click(screen.getByRole("button", { name: /acme-one/ }))
    const line = screen.getByText(/Starts/)
    expect(line.textContent).toContain("gone")
    expect(line.querySelector('[role="img"]')?.getAttribute("aria-label")).toBe(
      "The command gone-cli is not installed or was not detected.",
    )
    unmount()

    seed([entry({ worktree_path: "/wt/acme-one" })], {
      ...warned,
      bootstrap: { provider_warnings: {} },
    } as unknown as Partial<DuxState>)
    render(<WorktreesDialog />)
    fireEvent.click(screen.getByRole("button", { name: /acme-one/ }))
    expect(screen.queryByText(/Starts/)).toBeNull()
  })

  it("drops the pick and the typed name when the project it shows changes", () => {
    seed([entry({ worktree_path: "/wt/acme-one" })], {
      spine: {
        projects: [
          { id: "p1", name: "acme" },
          { id: "p2", name: "globex" },
        ],
        sessions: [],
      },
    } as unknown as Partial<DuxState>)
    const { rerender } = render(<WorktreesDialog />)
    fireEvent.click(screen.getByRole("button", { name: /acme-one/ }))
    fireEvent.change(screen.getByPlaceholderText("Display name"), {
      target: { value: "typed-name" },
    })

    mockState = {
      ...mockState,
      attachWorktreeTarget: "p2",
      attachWorktreeEntries: [entry({ worktree_path: "/wt/globex-two" })],
    } as DuxState
    rerender(<WorktreesDialog />)
    expect(screen.queryByPlaceholderText("Display name")).toBeNull()

    fireEvent.click(screen.getByRole("button", { name: /globex-two/ }))
    expect(
      (screen.getByPlaceholderText("Display name") as HTMLInputElement).value,
    ).toBe("globex-two")
  })

  it("loads Create agent until dux answers, keeps dux's refusal and the name, and closes once dux took it", async () => {
    attachWorktree.mockReset()
    closeAttachWorktree.mockReset()
    seed([entry({ worktree_path: "/wt/acme-one" })])
    render(<WorktreesDialog />)
    fireEvent.click(screen.getByRole("button", { name: /acme-one/ }))
    const name = screen.getByPlaceholderText("Display name") as HTMLInputElement
    fireEvent.change(name, { target: { value: "typed-name" } })
    await walkConfirmAnswers({
      confirm: "Create agent",
      send: attachWorktree,
      closed: closeAttachWorktree,
      kept: () => expect(name.value).toBe("typed-name"),
    })
    expect(attachWorktree).toHaveBeenLastCalledWith("p1", "/wt/acme-one", "typed-name")
  })

  it("closes on dux's late answer that it made the agent when the person changed nothing after the app stopped waiting", async () => {
    attachWorktree.mockReset()
    closeAttachWorktree.mockReset()
    seed([entry({ worktree_path: "/wt/acme-one" }), entry({ worktree_path: "/wt/acme-two" })])
    render(<WorktreesDialog />)
    fireEvent.click(screen.getByRole("button", { name: /acme-one/ }))
    await walkLateMade({ confirm: "Create agent", send: attachWorktree, closed: closeAttachWorktree })
  })

  it("stays as the person left it on dux's late answer that it made the agent when they picked another row and typed another name", async () => {
    attachWorktree.mockReset()
    closeAttachWorktree.mockReset()
    seed([entry({ worktree_path: "/wt/acme-one" }), entry({ worktree_path: "/wt/acme-two" })])
    render(<WorktreesDialog />)
    fireEvent.click(screen.getByRole("button", { name: /acme-one/ }))
    const name = screen.getByPlaceholderText("Display name") as HTMLInputElement
    await walkLateMade({
      confirm: "Create agent",
      send: attachWorktree,
      closed: closeAttachWorktree,
      change: () => {
        fireEvent.click(screen.getByRole("button", { name: /acme-two/ }))
        fireEvent.change(name, { target: { value: "second-one" } })
      },
    })
    expect(name.value).toBe("second-one")
  })

  it("stays as the person left it on dux's late answer that it made the agent when they picked another row alone", async () => {
    attachWorktree.mockReset()
    closeAttachWorktree.mockReset()
    seed([entry({ worktree_path: "/wt/acme-one" }), entry({ worktree_path: "/wt/acme-two" })])
    render(<WorktreesDialog />)
    fireEvent.click(screen.getByRole("button", { name: /acme-one/ }))
    const name = screen.getByPlaceholderText("Display name") as HTMLInputElement
    await walkLateMade({
      confirm: "Create agent",
      send: attachWorktree,
      closed: closeAttachWorktree,
      change: () => fireEvent.click(screen.getByRole("button", { name: /acme-two/ })),
    })
    expect(name.value).toBe("acme-one")
    attachWorktree.mockResolvedValueOnce({ kind: "went" })
    fireEvent.click(screen.getByRole("button", { name: "Create agent" }))
    expect(attachWorktree).toHaveBeenLastCalledWith("p1", "/wt/acme-two", "acme-one")
  })

  it("makes every row, the display name and each row's menu unavailable while dux has the adopt, and keeps Cancel", () => {
    attachWorktree.mockReset()
    attachWorktree.mockReturnValueOnce(new Promise(() => {}))
    seed([entry({ worktree_path: "/wt/acme-one" }), entry({ worktree_path: "/wt/acme-two" })], {
      attachWorktreeLeftovers: [
        {
          path: "/wt/acme/stuck",
          branches: ["feat"],
          undeletable: [],
          branch_provenance: "created",
          left_by: "agent",
          offers_delete: true,
          in_use: null,
          folder_present: true,
        },
      ],
    } as Partial<DuxState>)
    render(<WorktreesDialog />)
    fireEvent.click(screen.getByRole("button", { name: /acme-one/ }))
    fireEvent.click(screen.getByRole("button", { name: "Create agent" }))
    expect(attachWorktree).toHaveBeenCalledTimes(1)
    // A browser sends no press to a control that is unavailable.
    const controls = [
      screen.getByRole("button", { name: /acme-two/ }),
      screen.getByRole("button", { name: /acme-one/ }),
      screen.getByPlaceholderText("Display name"),
      ...screen.getAllByRole("button", { name: "Worktree actions" }),
      screen.getByRole("button", { name: "Left-over folder actions" }),
    ]
    for (const control of controls) expect(control.matches(":disabled")).toBe(true)
    expect(screen.getByRole("button", { name: "Cancel" }).matches(":disabled")).toBe(false)
  })

  it("draws the rows as the dialog draws its other unavailable rows while dux has the adopt", () => {
    attachWorktree.mockReset()
    attachWorktree.mockReturnValueOnce(new Promise(() => {}))
    seed([
      entry({ worktree_path: "/wt/acme-one" }),
      entry({ worktree_path: "/wt/acme-two" }),
      entry({
        branch_name: "held",
        worktree_path: "/wt/held",
        adoptable: false,
        agent_id: "s1",
        removal: "held",
        reason: "Already has an agent.",
      }),
    ])
    render(<WorktreesDialog />)
    const look = (classes: string[]) =>
      classes.filter((c) => c.startsWith("opacity-") || c.startsWith("cursor-")).sort()
    const heldRow = screen.getByText("tidy-otter", { selector: "code" }).closest("div.cursor-not-allowed")!
    const unavailable = look(heldRow.className.split(" "))
    expect(unavailable).toContain("cursor-not-allowed")
    const rows = () =>
      [/acme-one/, /acme-two/].map((name) =>
        screen.getByRole("button", { name }).parentElement!.className.split(" "),
      )
    fireEvent.click(screen.getByRole("button", { name: /acme-one/ }))
    for (const row of rows()) expect(look(row)).toEqual([])
    expect(rows()[1]).toContain("hover:bg-accent/60")
    expect(rows()[0]).toContain("bg-accent")
    fireEvent.click(screen.getByRole("button", { name: "Create agent" }))
    for (const row of rows()) {
      expect(look(row)).toEqual(unavailable)
      expect(row).not.toContain("hover:bg-accent/60")
      expect(row).not.toContain("bg-accent")
    }
    // The pointer rule in index.css outranks the row's cursor, so a row button
    // it claimed would show the pointer over most of an unavailable row.
    // A browser gives a button its own default cursor rather than its row's, so
    // the disabled button asks for the not-allowed cursor itself.
    for (const name of [/acme-one/, /acme-two/]) {
      const button = screen.getByRole("button", { name })
      expect(button.matches(pointerRuleSelector())).toBe(false)
      expect(button.matches(":disabled")).toBe(true)
      expect(button.className.split(" ")).toContain("disabled:cursor-not-allowed")
    }
  })

  it.each([
    ["dux refuses it", { kind: "refused", message: "dux refused it.", notice: "error" }],
    ["the app stops waiting", { kind: "unanswered", later: new Promise(() => {}) }],
  ] as const)("puts the caret back in the display name when %s", async (_when, answer) => {
    attachWorktree.mockReset()
    seed([entry({ worktree_path: "/wt/acme-one" })])
    render(<WorktreesDialog />)
    fireEvent.click(screen.getByRole("button", { name: /acme-one/ }))
    await walkFocusBack({
      field: () => screen.getByPlaceholderText("Display name"),
      send: attachWorktree,
      answer,
    })
  })

  it("names the display-name box for a screen reader and reads what it takes with it", () => {
    seed([entry({ worktree_path: "/wt/acme-one" })])
    render(<WorktreesDialog />)
    fireEvent.click(screen.getByRole("button", { name: /acme-one/ }))
    const box = screen.getByRole("textbox", { name: "Display name" })
    expect(document.getElementById(box.getAttribute("aria-describedby")!)?.textContent).toBe(
      "Display name only: the branch already exists. Any name git accepts for a branch.",
    )
  })

  it("offers no branch checkbox for a detached worktree", () => {
    // There is no branch to delete, so offering the choice would be a lie and
    // the request must not ask for one.
    const target = entry({
      worktree_path: "/wt/loose",
      branch_name: "detached 1a2b3c4",
      branch: null,
    })
    seed([target], {
      deleteWorktreeTarget: { projectId: "p1", entry: target },
    } as unknown as Partial<DuxState>)
    render(<WorktreesDialog />)

    expect(screen.queryByRole("checkbox", { hidden: true })).toBeNull()
    fireEvent.click(screen.getByRole("button", { name: "Delete worktree", hidden: true }))
    expect(deleteProjectWorktree).toHaveBeenCalledWith("p1", "/wt/loose", false, false)
  })

  it("offers Back only when the user drilled in from the project picker", () => {
    seed([entry()])
    render(<WorktreesDialog />)
    expect(screen.queryByRole("button", { name: "Projects" })).toBeNull()
    cleanup()

    seed([entry()], { attachWorktreeFromPicker: true } as Partial<DuxState>)
    render(<WorktreesDialog />)
    fireEvent.click(screen.getByRole("button", { name: "Projects" }))
    // Back returns to the project list; Cancel (still present) closes the lot.
    expect(openNewAgentPicker).toHaveBeenCalledWith("from_worktree")
    expect(screen.getByRole("button", { name: "Cancel" })).toBeTruthy()
  })

  it("still explains an empty project instead of dead-ending", () => {
    seed([])
    render(<WorktreesDialog />)
    const empty = screen.getByText(/no worktrees/i)
    expect(empty).toBeTruthy()
    expect(empty.parentElement?.className.split(/\s+/)).not.toContain("px-3")
  })

  it("shows dux's failure sentence with chips instead of an empty list when listing fails", () => {
    seed([], {
      attachWorktreeError: ["dux could not list worktrees for ", chip("acme"), ": git failed."],
    } as Partial<DuxState>)
    render(<WorktreesDialog />)
    const alert = screen.getByRole("alert")
    expect(alert.textContent).toBe("dux could not list worktrees for acme: git failed.")
    expect(alert.querySelector("code")?.textContent).toBe("acme")
    expect(screen.queryByText(/no worktrees/i)).toBeNull()
  })

  it("keeps existing worktrees on screen alongside dux's sentence when a refresh fails", () => {
    seed([entry({ worktree_path: "/wt/acme-one", branch_name: "acme-one" })], {
      attachWorktreeError: "dux's engine could not be reached. Try again.",
    } as Partial<DuxState>)
    render(<WorktreesDialog />)
    expect(screen.getByRole("button", { name: /acme-one/ })).toBeTruthy()
    expect(screen.getByRole("alert").textContent).toBe("dux's engine could not be reached. Try again.")
  })

  describe("left-over folders", () => {
    function leftover(
      overrides: Partial<LeftoverFolderView> = {},
    ): LeftoverFolderView {
      return {
        path: "/wt/acme/stuck",
        branches: ["feat"],
        undeletable: [],
        branch_provenance: "created",
        left_by: "agent",
        offers_delete: true,
        in_use: null,
        folder_present: true,
        ...overrides,
      }
    }

    async function openRowMenu() {
      fireEvent.click(
        screen.getByRole("button", { name: "Left-over folder actions" }),
      )
      await screen.findByRole("menu")
    }

    function menuLabels(): string[] {
      return screen.getAllByRole("menuitem").map((item) => item.textContent ?? "")
    }

    it("lists a left-over folder with its kept branches as chips", async () => {
      seed([], {
        attachWorktreeLeftovers: [leftover({ branches: ["feat", "feat-old"] })],
      } as Partial<DuxState>)
      render(<WorktreesDialog />)
      expect(screen.getByText("Left over after a delete")).toBeTruthy()
      expect(screen.getByText("stuck")).toBeTruthy()
      expect(screen.getByText("/wt/acme/stuck")).toBeTruthy()
      const kept = screen.getByText("feat", { selector: "code" })
      expect(kept.parentElement?.textContent).toBe("Kept branches feat and feat-old")
      // A project whose only rows are left-over folders is not empty.
      expect(screen.queryByText(/no worktrees/i)).toBeNull()
      await openRowMenu()
      expect(menuLabels()).toEqual(["Copy path", "Delete folder…"])
    })

    it("offers no delete while something is using the folder", async () => {
      seed([], {
        attachWorktreeLeftovers: [
          leftover({ in_use: "In use: a terminal open in it." }),
        ],
      } as Partial<DuxState>)
      render(<WorktreesDialog />)
      expect(screen.getByText("In use: a terminal open in it.")).toBeTruthy()
      await openRowMenu()
      expect(menuLabels()).toEqual(["Copy path"])
    })

    it("says a row whose folder is gone is about its kept branch", async () => {
      seed([], {
        attachWorktreeLeftovers: [leftover({ folder_present: false })],
      } as Partial<DuxState>)
      render(<WorktreesDialog />)
      expect(screen.getByText("Folder already removed; branch kept")).toBeTruthy()
      await openRowMenu()
      expect(menuLabels()).toEqual(["Copy path", "Delete branch…"])
    })

    it("offers only Copy path for a branch dux will not delete, and says why", async () => {
      seed([], {
        attachWorktreeLeftovers: [
          leftover({
            folder_present: false,
            branches: [],
            undeletable: [{ name: "feat", why: "moved" }],
            offers_delete: false,
          }),
        ],
      } as Partial<DuxState>)
      render(<WorktreesDialog />)
      expect(
        screen.getByTestId("leftover-kept-branch").textContent,
      ).toBe(
        "The branch feat is kept: it has moved since the folder was left behind. Delete it yourself with git branch -D 'feat'.",
      )
      await openRowMenu()
      expect(menuLabels()).toEqual(["Copy path"])
    })

    function confirmFor(
      folder: LeftoverFolderView,
      listed: LeftoverFolderView = folder,
    ) {
      seed([], {
        attachWorktreeLeftovers: [listed],
        deleteLeftoverTarget: { projectId: "p1", folder },
      } as Partial<DuxState>)
      render(<WorktreesDialog />)
    }

    const branchBox = () =>
      screen.getByRole("checkbox", { name: /also delete the branch/i, hidden: true })
    const confirmButton = () =>
      screen.getByRole("button", { name: "Delete folder", hidden: true })

    it.each(["created", null] as const)(
      "ticks the branch box for a %s branch and sends it with the delete",
      (provenance) => {
        confirmFor(leftover({ branch_provenance: provenance }))
        expect(branchBox().getAttribute("aria-checked")).toBe("true")
        expect(screen.queryByTestId("delete-leftover-branch-warning")).toBeNull()
        fireEvent.click(confirmButton())
        expect(deleteLeftoverFolder).toHaveBeenCalledWith(
          "p1",
          "/wt/acme/stuck",
          ["feat"],
        )
      },
    )

    it("starts the next folder's confirmation at its own default", () => {
      const stuck = leftover()
      const other = leftover({ path: "/wt/acme/other" })
      seed([], {
        attachWorktreeLeftovers: [stuck, other],
        deleteLeftoverTarget: { projectId: "p1", folder: stuck },
      } as Partial<DuxState>)
      const { rerender } = render(<WorktreesDialog />)
      fireEvent.click(branchBox())
      expect(branchBox().getAttribute("aria-checked")).toBe("false")
      mockState = {
        ...mockState,
        deleteLeftoverTarget: { projectId: "p1", folder: other },
      } as DuxState
      rerender(<WorktreesDialog />)
      expect(branchBox().getAttribute("aria-checked")).toBe("true")
    })

    it("leaves a branch that predates its agent unticked, warns, and keeps it", () => {
      confirmFor(leftover({ branch_provenance: "attached" }))
      expect(branchBox().getAttribute("aria-checked")).toBe("false")
      const warning = () => screen.getByTestId("delete-leftover-branch-warning")
      expect(warning().textContent).toBe("This branch existed before the agent.")
      // The branch is kept, so the line is not part of what the red callout loses.
      expect(warning().closest("[role=note]")).toBeNull()
      fireEvent.click(confirmButton())
      expect(deleteLeftoverFolder).toHaveBeenCalledWith("p1", "/wt/acme/stuck", [])
    })

    it("puts the warning that the branch predates its agent in the red callout only while ticking the box loses the branch", () => {
      confirmFor(leftover({ branch_provenance: "attached" }))
      const warning = () => screen.getByTestId("delete-leftover-branch-warning")
      fireEvent.click(branchBox())
      expect(branchBox().getAttribute("aria-checked")).toBe("true")
      expect(warning().closest("[role=note]")?.textContent).toContain("Danger:")
      fireEvent.click(branchBox())
      expect(warning().closest("[role=note]")).toBeNull()
    })

    it("says what is lost, and offers no branch box when no branch was kept", () => {
      confirmFor(leftover({ branches: [] }))
      expect(screen.getByTestId("delete-leftover-confirm").textContent).toBe(
        "Danger: /wt/acme/stuck and everything in it will be deleted from disk. Something was still writing into it when its agent was deleted; stop it first, or the delete fails again. This cannot be undone: dux has no trash.",
      )
      expect(screen.queryByRole("checkbox", { hidden: true })).toBeNull()
      fireEvent.click(confirmButton())
      expect(deleteLeftoverFolder).toHaveBeenCalledWith("p1", "/wt/acme/stuck", [])
    })

    const fate = () =>
      screen.getByTestId("delete-leftover-branch-fate").textContent

    it("says the branch's fate the way the box is ticked", () => {
      confirmFor(leftover())
      expect(fate()).toBe(
        "The branch feat will be deleted with it, unless it has moved since the folder was left behind.",
      )
      fireEvent.click(branchBox())
      expect(fate()).toBe("The branch feat is kept.")
    })

    it("deletes the kept branches when the folder is already gone", () => {
      confirmFor(
        leftover({
          folder_present: false,
          branches: ["feat", "feat-old"],
          branch_provenance: "attached",
        }),
      )
      expect(
        screen.getByRole("heading", { name: "Delete the kept branches?", hidden: true }),
      ).toBeTruthy()
      expect(screen.getByTestId("delete-leftover-confirm").textContent).toContain(
        "The left-over folder at /wt/acme/stuck is already gone, so nothing is deleted from disk.",
      )
      expect(fate()).toBe(
        "The branches feat and feat-old will be deleted, unless they have moved since the folder was left behind.",
      )
      expect(screen.getByTestId("delete-leftover-branch-warning").textContent).toBe(
        "feat-old existed before the agent.",
      )
      expect(
        screen.getByTestId("delete-leftover-branch-warning").closest("[role=note]"),
      ).not.toBeNull()
      // The delete IS the branches, so there is no box to untick.
      expect(screen.queryByRole("checkbox", { hidden: true })).toBeNull()
      fireEvent.click(
        screen.getByRole("button", { name: "Delete branches", hidden: true }),
      )
      expect(deleteLeftoverFolder).toHaveBeenCalledWith("p1", "/wt/acme/stuck", [
        "feat",
        "feat-old",
      ])
    })

    it("offers the box for the branch it can delete and says why it keeps the other", () => {
      confirmFor(
        leftover({
          undeletable: [
            { name: "feat-old", why: "checked_out", path: "/wt/acme/other" },
          ],
        }),
      )
      expect(
        screen.getByRole("checkbox", { name: "Also delete the branch feat", hidden: true }),
      ).toBeTruthy()
      expect(fate()).toBe(
        "The branch feat will be deleted with it, unless it has moved since the folder was left behind.",
      )
      expect(screen.getByTestId("delete-leftover-kept-branch").textContent).toBe(
        "The branch feat-old is kept: it is checked out in /wt/acme/other. Delete it yourself with git branch -D 'feat-old' once it is not.",
      )
      fireEvent.click(confirmButton())
      expect(deleteLeftoverFolder).toHaveBeenCalledWith("p1", "/wt/acme/stuck", ["feat"])
    })

    it("says the worktree manager's removal left the folder, by what left it", () => {
      confirmFor(leftover({ left_by: "manager" }))
      expect(screen.getByTestId("delete-leftover-confirm").textContent).toContain(
        "when its worktree was removed;",
      )
    })

    it.each([
      ["its kept branches changed", { branches: ["feat", "feat-old"] }],
      ["its folder went", { folder_present: false }],
      [
        "it keeps a branch it did not",
        { undeletable: [{ name: "feat-old", why: "moved" }] },
      ],
      ["it no longer offers a delete", { offers_delete: false }],
    ] as const)("closes when the row it was opened on changed: %s", (_why, change) => {
      confirmFor(leftover(), leftover(change))
      expect(screen.queryByTestId("delete-leftover-confirm")).toBeNull()
    })

    it("closes when a branch it keeps is kept for another reason", () => {
      confirmFor(
        leftover({ undeletable: [{ name: "feat-old", why: "no_commit" }] }),
        leftover({ undeletable: [{ name: "feat-old", why: "moved" }] }),
      )
      expect(screen.queryByTestId("delete-leftover-confirm")).toBeNull()
    })

    it("loads Delete folder until dux answers, keeps dux's refusal with chips, and closes once it went", async () => {
      confirmFor(leftover())
      const held = deferred<ConfirmAnswer>()
      deleteLeftoverFolder.mockReturnValueOnce(held.promise)

      const button = confirmButton()
      fireEvent.click(button)
      expect(button.getAttribute("aria-busy")).toBe("true")
      expect(branchBox().getAttribute("data-disabled")).not.toBeNull()
      expect(
        screen.getAllByRole("button", { name: "Cancel", hidden: true }).every((b) => !b.hasAttribute("disabled")),
      ).toBe(true)
      fireEvent.click(button)
      expect(deleteLeftoverFolder).toHaveBeenCalledTimes(1)
      expect(closeDeleteLeftover).not.toHaveBeenCalled()

      held.resolve({
        kind: "refused",
        message: ["Something is still using ", chip("/wt/acme/stuck"), "."],
        notice: "error",
      })
      const alert = await vi.waitFor(() => {
        const lines = screen
          .getAllByRole("alert", { hidden: true })
          .filter((el) => el.textContent === "Something is still using /wt/acme/stuck.")
        expect(lines).toHaveLength(1)
        return lines[0]
      })
      expect(alert.querySelector("code")?.textContent).toBe("/wt/acme/stuck")
      expect(closeDeleteLeftover).not.toHaveBeenCalled()
      expect(button.getAttribute("aria-busy")).toBeNull()

      deleteLeftoverFolder.mockResolvedValueOnce({ kind: "went" })
      fireEvent.click(button)
      await vi.waitFor(() => expect(closeDeleteLeftover).toHaveBeenCalledTimes(1))
    })
  })

  it("loads Delete worktree until dux answers, keeps dux's refusal with chips, and closes once it went", async () => {
    const target = entry({ worktree_path: "/wt/messy", branch_name: "messy", branch: "messy" })
    seed([target], {
      deleteWorktreeTarget: { projectId: "p1", entry: target },
    } as unknown as Partial<DuxState>)
    render(<WorktreesDialog />)

    const held = deferred<ConfirmAnswer>()
    deleteProjectWorktree.mockReturnValueOnce(held.promise)
    const button = screen.getByRole("button", { name: "Delete worktree", hidden: true })
    const box = screen.getByRole("checkbox", { name: /also delete the branch messy/i, hidden: true })
    fireEvent.click(box)
    expect(box.getAttribute("aria-checked")).toBe("false")

    fireEvent.click(button)
    expect(button.getAttribute("aria-busy")).toBe("true")
    expect(box.getAttribute("data-disabled")).not.toBeNull()
    fireEvent.click(button)
    expect(deleteProjectWorktree).toHaveBeenCalledTimes(1)
    expect(closeDeleteWorktree).not.toHaveBeenCalled()

    held.resolve({
      kind: "refused",
      message: ["An agent is working in ", chip("/wt/messy"), ". Delete that agent first."],
      notice: "error",
    })
    const alert = await vi.waitFor(() => {
      const lines = screen
        .getAllByRole("alert", { hidden: true })
        .filter((el) => el.textContent === "An agent is working in /wt/messy. Delete that agent first.")
      expect(lines).toHaveLength(1)
      return lines[0]
    })
    expect(alert.querySelector("code")?.textContent).toBe("/wt/messy")
    expect(closeDeleteWorktree).not.toHaveBeenCalled()
    expect(box.getAttribute("aria-checked")).toBe("false")
    expect(button.getAttribute("aria-busy")).toBeNull()

    deleteProjectWorktree.mockResolvedValueOnce({ kind: "went" })
    fireEvent.click(button)
    await vi.waitFor(() => expect(closeDeleteWorktree).toHaveBeenCalledTimes(1))
  })
})
