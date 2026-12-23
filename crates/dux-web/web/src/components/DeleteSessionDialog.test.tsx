// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react"

import { answerRead } from "@/lib/jsonRequest"
import { chip } from "@/lib/prose"
import { SessionsApiError } from "@/lib/sessionsApi"
import type { DuxState } from "@/lib/store"
import { installBrowserHistory } from "@/test/browserHistory"
import { installBootStubs } from "@/test/bootStubs"

let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    deleteSession: vi.fn(),
    closeDelete: vi.fn(),
  }
})

// The branch-risk and folder-file reads are real HTTP calls; stub only those
// methods and leave the rest of the client alone.
vi.mock("@/lib/sessionsApi", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/sessionsApi")>()
  return {
    ...actual,
    sessionsApi: {
      ...actual.sessionsApi,
      branchUnpushed: vi.fn(),
      folderFiles: vi.fn(),
    },
  }
})

installBootStubs()
// A history the store gives the dialog an entry in, so Back reaches it the way
// the browser delivers it.
const browser = installBrowserHistory()
const { DeleteSessionDialog } = await import("./DeleteSessionDialog")
const store = await import("@/lib/store")
const api = await import("@/lib/sessionsApi")
const deleteSession = vi.mocked(store.deleteSession)
const closeDelete = vi.mocked(store.closeDelete)
const branchUnpushed = vi.mocked(api.sessionsApi.branchUnpushed)
const folderFiles = vi.mocked(api.sessionsApi.folderFiles)

function managed(branch: string) {
  return {
    kind: "managed" as const,
    project_id: "p1",
    branch_name: branch,
    initial_branch: branch,
    branch_provenance: "created" as const,
    source_branch: "main",
    worktree_path: "/tmp/" + branch,
  }
}

const session1 = {
  id: "s1",
  title: "quacky-mallard",
  workspace: managed("dux/s1"),
}
const session2 = {
  id: "s2",
  title: "wobbly-duckling",
  workspace: managed("dux/s2"),
}

const OID_A = "a".repeat(40)
const OID_B = "b".repeat(40)
const OID_C = "c".repeat(40)

type Origin = "dux" | "attached" | "adopted" | "not_dux" | "after" | "before" | "unknown"

// A branch offer as the server answers it. Every count is zero unless a test
// says otherwise, so no warning grows a count sentence it did not ask for.
function offer(
  current: { name: string; origin: Origin; oid?: string } | null,
  others: { name: string; origin: Origin; oid: string }[] = [],
  extra: Partial<import("@/lib/sessionsApi").BranchOffer> = {},
): import("@/lib/sessionsApi").BranchOffer {
  return {
    current_name: current?.name ?? "dux/s1",
    current: current && { oid: OID_A, ...current },
    current_unpushed: { count: 0, has_remote_refs: true },
    current_unpushed_error: null,
    others,
    others_unpushed: others.length ? { count: 0, has_remote_refs: true } : null,
    others_unpushed_error: null,
    both_unpushed: { count: 0, has_remote_refs: true },
    both_unpushed_error: null,
    protected: [],
    uncommitted_files: 0,
    uncommitted_files_error: null,
    ...extra,
  }
}

function seed(target: string | null, sessions: unknown[]) {
  mockState = {
    deleteTarget: target,
    spine: { sessions },
  } as unknown as DuxState
}

beforeEach(() => {
  installBootStubs()
  deleteSession.mockClear()
  closeDelete.mockClear()
  branchUnpushed.mockReset()
  branchUnpushed.mockResolvedValue(offer({ name: "dux/s1", origin: "dux" }))
  folderFiles.mockReset()
  folderFiles.mockResolvedValue({ created_by_dux: true, files: { state: "counted", count: 0 } })
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

// A sentence with names in it is split across chips, so it is found by the
// paragraph's whole text rather than by one text node.
function paragraph(pattern: RegExp): HTMLElement {
  const found = screen
    .getAllByText((_, el) => el?.tagName === "P" && pattern.test(el.textContent ?? ""))
  return found[0]
}

function chipsIn(el: HTMLElement): (string | null)[] {
  return [...el.querySelectorAll("code")].map((c) => c.textContent)
}

function tickWorktree() {
  fireEvent.click(
    screen.getByRole("checkbox", {
      name: "Also delete the git worktree (irreversible)",
    }),
  )
}

function currentBox(): HTMLElement {
  return screen.getByRole("checkbox", { name: /Also delete the branch / })
}

function othersBox(): HTMLElement | null {
  return screen.queryByRole("checkbox", { name: /Also delete the other branch/ })
}

describe("DeleteSessionDialog", () => {
  it("opens for an existing session, and the browser's Back abandons it", async () => {
    seed("s1", [session1])
    const before = browser.index
    render(<DeleteSessionDialog />)
    expect(screen.getByText("Delete agent?")).toBeTruthy()
    expect(paragraph(/^This removes the agent session quacky-mallard/)).toBeTruthy()
    await waitFor(() => {
      expect(browser.index).toBe(before + 1)
    })
    act(() => browser.back())
    expect(closeDelete).toHaveBeenCalledOnce()
    expect(deleteSession).not.toHaveBeenCalled()
  })


  // The branch is its own decision, so it is its own box. It appears only once
  // the worktree is going, because git will not delete a branch that is still
  // checked out in a worktree.
  it("offers the branch box only once the worktree box is ticked", async () => {
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    expect(screen.queryByRole("checkbox", { name: /Also delete the branch/ }))
      .toBeNull()
    tickWorktree()
    expect(currentBox()).toBeTruthy()
    await waitFor(() => expect(currentBox().getAttribute("aria-disabled")).not.toBe("true"))
  })

  // Until the offer lands nothing is pinned, so nothing can be deleted on a
  // guess: the box is there from the tick, named after the spine's branch, but
  // disabled, and a Delete pressed now keeps every branch, saying why on the
  // wire.
  it("disables the boxes while the offer is pending, and sends no pins", () => {
    vi.useFakeTimers()
    try {
      branchUnpushed.mockReturnValue(new Promise(() => {}))
      seed("s1", [session1])
      render(<DeleteSessionDialog />)
      tickWorktree()
      const box = screen.getByRole("checkbox", {
        name: "Also delete the branch dux/s1",
      })
      expect(box.getAttribute("aria-disabled")).toBe("true")
      expect(box.getAttribute("aria-checked")).toBe("false")
      expect(othersBox()).toBeNull()
      const confirm = screen.getByRole("button", { name: "Delete" })
      expect((confirm as HTMLButtonElement).disabled).toBe(false)
      fireEvent.click(confirm)
      const unchecked = { delete: false, branches: [], unchecked: "pending" }
      expect(deleteSession).toHaveBeenCalledWith(
        "s1",
        true,
        { current: unchecked, others: unchecked },
        null,
        null,
      )
    } finally {
      vi.useRealTimers()
    }
  })

  // The agent's own branch is dux's, so a good answer would tick its box; a
  // failed one leaves it unticked, and the pill keeps saying why.
  it("keeps the boxes disabled and unticked when the check fails, and the pill says why", async () => {
    vi.useFakeTimers()
    try {
      branchUnpushed.mockRejectedValue(new Error("git could not be run"))
      seed("s1", [session1])
      render(<DeleteSessionDialog />)
      await act(async () => {})
      tickWorktree()
      act(() => vi.advanceTimersByTime(5000))
      const pill = screen.getByRole("status")
      expect(pill.textContent).toBe(
        "dux could not check the branches (git could not be run), so they will be kept.",
      )
      expect(chipsIn(pill)).toEqual([])
      expect(currentBox().getAttribute("aria-disabled")).toBe("true")
      expect(currentBox().getAttribute("aria-checked")).toBe("false")
    } finally {
      vi.useRealTimers()
    }
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    const unchecked = { delete: false, branches: [], unchecked: "failed" }
    expect(deleteSession).toHaveBeenCalledWith(
      "s1",
      true,
      { current: unchecked, others: unchecked },
      null,
        null,
    )
  })

  it("gives a failed branch-unpushed reply's sentence and chips as their own sentence in both the pill and the worktree note", async () => {
    const failed = [
      "dux could not check branches for ",
      chip("quacky-mallard"),
      ": engine stopped.",
    ]
    branchUnpushed.mockRejectedValue(
      new SessionsApiError("dux could not check branches for quacky-mallard: engine stopped.", 503, null, {
        ...answerRead(null),
        kind: "no-answer",
        reason: "not-sent",
        said: failed,
      }),
    )
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    await act(async () => {})
    tickWorktree()
    const pill = screen.getByRole("status")
    expect(pill.textContent).toBe(
      "dux could not check the branches, so they will be kept. dux could not check branches for quacky-mallard: engine stopped.",
    )
    expect(chipsIn(pill)).toEqual(["quacky-mallard"])
    const noteText =
      "dux could not look for uncommitted files in quacky-mallard; check it before deleting it. dux could not check branches for quacky-mallard: engine stopped."
    const note = screen
      .getAllByText((_, el) => el?.textContent === noteText && el.querySelector("svg") !== null)
      .at(-1)!
    expect(chipsIn(note)).toEqual(["quacky-mallard", "quacky-mallard"])
    expect(note.closest("[role='alert'],[role='status']")).toBeNull()
  })

  it("gives a network failure sentence as its own sentence after what the failed check means", async () => {
    branchUnpushed.mockRejectedValue(
      new SessionsApiError("Could not reach the server.", 0, null, {
        ...answerRead(null),
        kind: "no-answer",
        reason: "network",
        said: null,
      }),
    )
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    await act(async () => {})
    tickWorktree()
    expect(screen.getByRole("status").textContent).toBe(
      "dux could not check the branches, so they will be kept. Could not reach the server.",
    )
    const noteText =
      "dux could not look for uncommitted files in quacky-mallard; check it before deleting it. Could not reach the server."
    expect(
      screen.getAllByText((_, el) => el?.textContent === noteText && el.querySelector("svg") !== null)
        .length,
    ).toBeGreaterThan(0)
  })

  it("keeps dux's own sentences verbatim without lowercasing or joining with semicolons", async () => {
    // 1) Multi-sentence answer with chips before a full stop.
    branchUnpushed.mockRejectedValueOnce(
      new SessionsApiError("Could not read dux/s1. Try again in a moment.", 500, null, {
        ...answerRead(null),
        kind: "failed",
        reason: "failed",
        said: ["Could not read ", chip("dux/s1"), ". Try again in a moment."],
      }),
    )
    seed("s1", [session1])
    const first = render(<DeleteSessionDialog />)
    await act(async () => {})
    tickWorktree()
    const chipPill = screen.getByRole("status")
    expect(chipPill.textContent).toBe(
      "dux could not check the branches, so they will be kept. Could not read dux/s1. Try again in a moment.",
    )
    expect(chipsIn(chipPill)).toEqual(["dux/s1"])
    const chipNote =
      "dux could not look for uncommitted files in quacky-mallard; check it before deleting it. Could not read dux/s1. Try again in a moment."
    expect(
      screen.getAllByText((_, el) => el?.textContent === chipNote && el.querySelector("svg") !== null)
        .length,
    ).toBeGreaterThan(0)
    first.unmount()

    // 2) Sentences with ordinary starters, questions, abbreviations, or device names stay verbatim.
    for (const raw of [
      "dux's engine could not be reached. Try again in a moment.",
      "In dux's records, this agent is missing.",
      "Unable to reach git. Try again.",
      "Something failed (e.g. a lock). Try again.",
      "Is git running? Try again.",
      "Firefox on Linux is driving this agent. Take over first.",
    ]) {
      branchUnpushed.mockRejectedValueOnce(
        new SessionsApiError(raw, 503, null, {
          ...answerRead(null),
          kind: "no-answer",
          reason: "not-sent",
          said: raw,
        }),
      )
      const view = render(<DeleteSessionDialog />)
      await act(async () => {})
      tickWorktree()
      expect(screen.getByRole("status").textContent).toBe(
        `dux could not check the branches, so they will be kept. ${raw}`,
      )
      view.unmount()
    }
  })

  it("fails the first box alone when git could not read the current branch", async () => {
    branchUnpushed.mockResolvedValue(
      offer(null, [{ name: "spike", origin: "dux", oid: OID_B }]),
    )
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    tickWorktree()
    await waitFor(() => expect(othersBox()?.getAttribute("aria-checked")).toBe("true"))
    const pill = screen.getByRole("status")
    expect(pill.textContent).toBe(
      "dux could not check dux/s1 (git could not read the branch), so it will be kept.",
    )
    expect(chipsIn(pill)).toEqual(["dux/s1"])
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    expect(deleteSession).toHaveBeenCalledWith(
      "s1",
      true,
      {
        current: { delete: false, branches: [], unchecked: "failed" },
        others: {
          delete: true,
          branches: [{ name: "spike", oid: OID_B }],
          offered: ["spike"],
        },
      },
      null,
        null,
    )
  })

  // A ready answer that could not read the current branch is a failed check:
  // the pill never says the branches were checked, and the reason is said once.
  it("keeps the warning pill when git could not read the current branch", async () => {
    vi.useFakeTimers()
    try {
      let answer: (o: import("@/lib/sessionsApi").BranchOffer) => void = () => {}
      branchUnpushed.mockReturnValue(new Promise((resolve) => (answer = resolve)))
      seed("s1", [session1])
      render(<DeleteSessionDialog />)
      tickWorktree()
      await act(async () => answer(offer(null)))
      const reason =
        "dux could not check dux/s1 (git could not read the branch), so it will be kept."
      expect(screen.getByRole("status").textContent).toBe(reason)
      act(() => vi.advanceTimersByTime(5000))
      expect(screen.getByRole("status").textContent).toBe(reason)
      expect(screen.queryByText(/unpushed work/)).toBeNull()
      expect(screen.getAllByText(/could not check/)).toHaveLength(1)
      expect(currentBox().getAttribute("aria-disabled")).toBe("true")
      expect(currentBox().getAttribute("aria-checked")).toBe("false")
    } finally {
      vi.useRealTimers()
    }
  })

  // Every box's row is the touch floor on a phone, so a tap beside a box
  // still lands on it.
  it("gives the worktree and branch rows the touch floor", async () => {
    branchUnpushed.mockResolvedValue(
      offer({ name: "dux/s1", origin: "dux" }, [
        { name: "spike", origin: "dux", oid: OID_B },
      ]),
    )
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    tickWorktree()
    await waitFor(() => expect(othersBox()).toBeTruthy())
    for (const id of ["delete-worktree", "delete-branch", "delete-other-branches"]) {
      const row = document.getElementById(id)!.parentElement!
      expect(row.className).toContain("max-md:min-h-10")
    }
  })

  it("draws the first box and its label disabled while it cannot be answered", () => {
    branchUnpushed.mockReturnValue(new Promise(() => {}))
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    tickWorktree()
    const box = currentBox()
    expect(box.hasAttribute("data-disabled")).toBe(true)
    expect(box.className).toContain("data-disabled:opacity-50")
    const label = document.querySelector('label[for="delete-branch"]') as HTMLElement
    expect(label.className).toContain("peer-data-disabled:opacity-50")
  })

  // The pill's own height follows what it measures, so a one-line pill turning
  // into a two-line one can be transitioned rather than jumping.
  it("sizes the pill's wrapper to the pill's measured height as it changes", () => {
    const observers: { cb: ResizeObserverCallback; el: Element }[] = []
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(private cb: ResizeObserverCallback) {}
        observe(el: Element) {
          observers.push({ cb: this.cb, el })
        }
        disconnect() {}
      },
    )
    const resize = (blockSize: number) =>
      act(() => {
        for (const { cb, el } of observers) {
          const entry = { target: el, borderBoxSize: [{ blockSize, inlineSize: 100 }] }
          cb([entry] as unknown as ResizeObserverEntry[], {} as ResizeObserver)
        }
      })
    branchUnpushed.mockReturnValue(new Promise(() => {}))
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    const pill = screen.getByRole("status")
    const content = pill.parentElement!
    const wrapper = content.parentElement!
    ;(pill.lastElementChild as HTMLElement).style.lineHeight = "16px"
    expect(observers.map((o) => o.el)).toContain(content)
    resize(16)
    expect(wrapper.style.height).toBe("16px")
    expect(pill.className).toContain("rounded-full")
    resize(42)
    expect(wrapper.style.height).toBe("42px")
    expect(pill.className).toContain("rounded-lg")
    expect(pill.className).not.toContain("rounded-full")
  })

  // The project's own branch is named and offered in no box: never a failed
  // check, and the delete says the box was not offered.
  it("names the project's own branch and offers no box for it", async () => {
    branchUnpushed.mockResolvedValue(offer(null, [], { protected: ["dux/s1"] }))
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    tickWorktree()
    expect(await screen.findByText(/is the project's own branch, so dux keeps it\./)).toBeTruthy()
    expect(screen.queryByText(/could not check the branches/)).toBeNull()
    expect(screen.queryByText(/No branches to check/)).toBeNull()
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    const notOffered = { delete: false, branches: [], unchecked: "not_offered" }
    expect(deleteSession).toHaveBeenCalledWith(
      "s1",
      true,
      { current: notOffered, others: notOffered },
      null,
        null,
    )
  })

  it("offers no second box when the worktree was on no other branch", async () => {
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    tickWorktree()
    await waitFor(() => expect(currentBox().getAttribute("aria-checked")).toBe("true"))
    expect(othersBox()).toBeNull()
  })

  // The first box is ticked for a branch made after the agent started (the
  // user's answer for a switch onto a new branch) and unticked for one that
  // predates it, which also says why.
  it("defaults the first box by origin", async () => {
    branchUnpushed.mockResolvedValue(offer({ name: "feat", origin: "after" }))
    seed("s1", [session1])
    const { unmount } = render(<DeleteSessionDialog />)
    tickWorktree()
    await waitFor(() => expect(currentBox().getAttribute("aria-checked")).toBe("true"))
    unmount()

    branchUnpushed.mockResolvedValue(offer({ name: "develop", origin: "before" }))
    render(<DeleteSessionDialog />)
    tickWorktree()
    expect(
      await screen.findByText(/This branch existed before the agent\./),
    ).toBeTruthy()
    expect(currentBox().getAttribute("aria-checked")).toBe("false")
  })

  // The second box is ticked only when dux can prove every branch in it is
  // its own: one branch made after the agent started is not proof.
  it("defaults the second box to ticked only when every branch is dux's", async () => {
    branchUnpushed.mockResolvedValue(
      offer({ name: "dux/s1", origin: "dux" }, [
        { name: "a", origin: "dux", oid: OID_B },
        { name: "spike", origin: "after", oid: OID_C },
      ]),
    )
    seed("s1", [session1])
    const { unmount } = render(<DeleteSessionDialog />)
    tickWorktree()
    await waitFor(() => expect(othersBox()).toBeTruthy())
    expect(othersBox()!.getAttribute("aria-checked")).toBe("false")
    expect(
      paragraph(
        /dux did not make spike\. It appeared after this agent started, so the agent, or something else working in the repository, may have made it\./,
      ),
    ).toBeTruthy()
    unmount()

    branchUnpushed.mockResolvedValue(
      offer({ name: "dux/s1", origin: "dux" }, [
        { name: "a", origin: "dux", oid: OID_B },
        { name: "b", origin: "dux", oid: OID_C },
      ]),
    )
    render(<DeleteSessionDialog />)
    tickWorktree()
    await waitFor(() => expect(othersBox()).toBeTruthy())
    expect(othersBox()!.getAttribute("aria-checked")).toBe("true")
  })

  it("sends the pinned entries of a ticked box and nothing for an unticked one", async () => {
    branchUnpushed.mockResolvedValue(
      offer({ name: "dux/s1", origin: "dux" }, [
        { name: "a", origin: "dux", oid: OID_B },
        { name: "b", origin: "dux", oid: OID_C },
      ]),
    )
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    tickWorktree()
    await waitFor(() => expect(othersBox()).toBeTruthy())
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    expect(deleteSession).toHaveBeenLastCalledWith(
      "s1",
      true,
      {
        current: {
          delete: true,
          branches: [{ name: "dux/s1", oid: OID_A }],
          offered: ["dux/s1"],
        },
        others: {
          delete: true,
          branches: [
            { name: "a", oid: OID_B },
            { name: "b", oid: OID_C },
          ],
          offered: ["a", "b"],
        },
      },
      null,
        null,
    )
  })

  // Either default is overridable in either direction: a predating branch
  // ticked, dux's own branches unticked.
  it("lets the user override both boxes", async () => {
    branchUnpushed.mockResolvedValue(
      offer({ name: "develop", origin: "before" }, [
        { name: "spike", origin: "dux", oid: OID_B },
      ]),
    )
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    tickWorktree()
    await waitFor(() => expect(othersBox()).toBeTruthy())
    fireEvent.click(currentBox())
    fireEvent.click(othersBox()!)
    expect(paragraph(/Unticked, it stays as an ordinary branch\./)).toBeTruthy()
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    expect(deleteSession).toHaveBeenLastCalledWith(
      "s1",
      true,
      {
        current: {
          delete: true,
          branches: [{ name: "develop", oid: OID_A }],
          offered: ["develop"],
        },
        others: { delete: false, branches: [], offered: ["spike"] },
      },
      null,
        null,
    )
  })

  // A dux-made `born` with three commits of its own under a `drifted` with
  // one more: the sentence follows the ticks, and with both ticked it counts
  // all four, which neither box's own count would show.
  it("says what the boxes ticked right now lose", async () => {
    branchUnpushed.mockResolvedValue(
      offer(
        { name: "drifted", origin: "after" },
        [{ name: "born", origin: "dux", oid: OID_B }],
        {
          current_unpushed: { count: 1, has_remote_refs: true },
          others_unpushed: { count: 0, has_remote_refs: true },
          both_unpushed: { count: 4, has_remote_refs: true },
        },
      ),
    )
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    tickWorktree()
    expect(
      await screen.findByText(
        /loses 4 commits that are on no remote and no branch that stays\./,
      ),
    ).toBeTruthy()
    fireEvent.click(othersBox()!)
    expect(
      paragraph(/^Deleting drifted loses 1 commit that is on no remote/),
    ).toBeTruthy()
    fireEvent.click(currentBox())
    expect(screen.queryByText(/^Deleting /)).toBeNull()
    fireEvent.click(othersBox()!)
    expect(othersBox()!.getAttribute("aria-checked")).toBe("true")
    expect(screen.queryByText(/^Deleting /)).toBeNull()
  })

  // Removing the worktree deletes every file in it that is not committed, which
  // the branch check never sees: the ticked worktree box says how many, naming
  // the agent as a chip, and an unticked one says nothing.
  it("warns how many uncommitted files go with the worktree, only while its box is ticked", async () => {
    branchUnpushed.mockResolvedValue(
      offer({ name: "dux/s1", origin: "dux" }, [], { uncommitted_files: 3 }),
    )
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    await act(async () => {})
    const hidden = paragraph(/aren't committed and will be deleted/)
    expect(hidden.closest("[aria-hidden='true']")).not.toBeNull()
    tickWorktree()
    const warning = paragraph(/aren't committed and will be deleted/)
    expect(warning.closest("[aria-hidden='true']")).toBeNull()
    expect(warning.textContent).toBe(
      "3 files in quacky-mallard aren't committed and will be deleted.",
    )
    expect(chipsIn(warning)).toEqual(["quacky-mallard"])
    expect(warning.className).toContain("text-destructive")
  })

  it("says one uncommitted file in the singular, and nothing for a clean worktree", async () => {
    branchUnpushed.mockResolvedValue(
      offer({ name: "dux/s1", origin: "dux" }, [], { uncommitted_files: 1 }),
    )
    seed("s1", [session1])
    const { unmount } = render(<DeleteSessionDialog />)
    tickWorktree()
    await waitFor(() =>
      expect(paragraph(/isn't committed/).textContent).toBe(
        "1 file in quacky-mallard isn't committed and will be deleted.",
      ),
    )
    unmount()

    branchUnpushed.mockResolvedValue(offer({ name: "dux/s1", origin: "dux" }))
    render(<DeleteSessionDialog />)
    tickWorktree()
    await waitFor(() =>
      expect(currentBox().getAttribute("aria-disabled")).not.toBe("true"),
    )
    expect(screen.queryByText(/committed and will be deleted/)).toBeNull()
    expect(screen.queryByText(/uncommitted files/)).toBeNull()
  })

  // A worktree dux cannot confirm it made is not looked in, and the box says so in one
  // sentence with the folder as a chip, not as a failed look.
  it("says it does not look in a folder it cannot confirm it made", async () => {
    branchUnpushed.mockResolvedValue(
      offer({ name: "dux/s1", origin: "dux" }, [], {
        uncommitted_files: null,
        uncommitted_files_error: null,
        uncommitted_files_unlooked: { folder: "~/worktrees/app/s1", why: "replaced" },
      }),
    )
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    tickWorktree()
    const line = await waitFor(() => paragraph(/^dux does not look in the folder at /))
    expect(line.textContent).toBe(
      "dux does not look in the folder at ~/worktrees/app/s1 because it cannot confirm it is the one it made, and deleting the agent leaves that folder as it is.",
    )
    expect(chipsIn(line)).toEqual(["~/worktrees/app/s1"])
  })

  // While git is asked the box says so quietly; a look that failed says so as
  // an error rather than reading as a clean worktree, whether the files alone
  // or the whole check failed.
  it("says it is still looking, and says so when git could not look", async () => {
    let answer: (o: import("@/lib/sessionsApi").BranchOffer) => void = () => {}
    branchUnpushed.mockReturnValue(new Promise((resolve) => (answer = resolve)))
    seed("s1", [session1])
    const { unmount } = render(<DeleteSessionDialog />)
    tickWorktree()
    const looking = paragraph(/^Looking for uncommitted files in /)
    expect(looking.textContent).toBe("Looking for uncommitted files in quacky-mallard…")
    expect(looking.className).toContain("text-muted-foreground")
    await act(async () =>
      answer(
        offer({ name: "dux/s1", origin: "dux" }, [], {
          uncommitted_files: null,
          uncommitted_files_error: "fatal: not a git repository",
        }),
      ),
    )
    // A failed look is dux's failure: the error block with its icon, silent
    // because it stands in the dialog rather than answering a press.
    const failedBlock = (text: string) => {
      const block = screen
        .getAllByText((_, el) => el?.textContent === text && el.querySelector("svg") !== null)
        .at(-1)!
      const icon = block.querySelector("svg")!
      expect(icon.getAttribute("class")).toContain("lucide-circle-alert")
      expect(icon.getAttribute("aria-hidden")).toBe("true")
      expect(block.closest("[role='alert'],[role='status']")).toBeNull()
      expect(chipsIn(block)).toEqual(["quacky-mallard"])
    }
    failedBlock(
      "dux could not look for uncommitted files in quacky-mallard (fatal: not a git repository); check it before deleting it.",
    )
    unmount()

    branchUnpushed.mockRejectedValue(new Error("git could not be run"))
    render(<DeleteSessionDialog />)
    tickWorktree()
    await waitFor(() =>
      failedBlock(
        "dux could not look for uncommitted files in quacky-mallard (git could not be run); check it before deleting it.",
      ),
    )
  })

  // Whether a missing first box is the project's own branch is decided from
  // the name the offer was read for, not from the agent's branch now.
  it("decides the missing first box from the name the offer was read for", async () => {
    branchUnpushed.mockResolvedValue(
      offer(null, [], { current_name: "release-1.2", protected: ["release-1.2"] }),
    )
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    tickWorktree()
    expect(await screen.findByText(/is the project's own branch/)).toBeTruthy()
    expect(screen.queryByText(/could not check the branches/)).toBeNull()
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    const notOffered = { delete: false, branches: [], unchecked: "not_offered" }
    expect(deleteSession).toHaveBeenLastCalledWith(
      "s1",
      true,
      { current: notOffered, others: notOffered },
      null,
        null,
    )
  })

  // The pill is drawn from the first frame so its arrival moves nothing; the
  // same pill then says the answer and never leaves.
  it("shows the checking pill from the first frame, then the answer in the same pill, which stays", async () => {
    vi.useFakeTimers()
    try {
      let answer: (o: import("@/lib/sessionsApi").BranchOffer) => void = () => {}
      branchUnpushed.mockReturnValue(new Promise((resolve) => (answer = resolve)))
      seed("s1", [session1])
      render(<DeleteSessionDialog />)
      const checking = screen.getByRole("status")
      expect(checking.textContent).toBe(
        "Looking for unpushed work on the branches…",
      )
      // The room for a two-line answer is held from the first frame too.
      const slot = checking.closest('[data-slot="branch-check-slot"]')!
      expect(slot.className).toContain("min-h-[calc(2*var(--text-xs)*var(--text-xs--line-height)+13px)]")
      await act(async () => answer(offer({ name: "dux/s1", origin: "dux" })))
      expect(screen.getByRole("status")).toBe(checking)
      expect(checking.closest('[data-slot="branch-check-slot"]')).toBe(slot)
      expect(checking.textContent).toBe("No unpushed work on dux/s1.")
      act(() => vi.advanceTimersByTime(5000))
      expect(screen.getByRole("status")).toBe(checking)
      expect(checking.textContent).toBe("No unpushed work on dux/s1.")
    } finally {
      vi.useRealTimers()
    }
  })

  // With nothing offered the pending pill, drawn before the dialog could know,
  // stays and says why there is nothing to check, once.
  it("keeps the pill when no branch is offered, naming the project's own branch once", async () => {
    let answer: (o: import("@/lib/sessionsApi").BranchOffer) => void = () => {}
    branchUnpushed.mockReturnValue(new Promise((resolve) => (answer = resolve)))
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    const checking = screen.getByRole("status")
    await act(async () => answer(offer(null, [], { protected: ["dux/s1"] })))
    expect(screen.getByRole("status")).toBe(checking)
    expect(checking.textContent).toBe(
      "dux/s1 is the project's own branch, so dux keeps it.",
    )
    expect(checking.className).not.toContain("dux-")
    tickWorktree()
    expect(screen.getAllByText(/is the project's own branch/)).toHaveLength(1)
    expect(screen.queryByText(/No branches to check/)).toBeNull()
  })

  // The answer says, before anything is ticked, whether deleting the branches
  // would lose work that exists nowhere else: neutral grey when it would lose
  // nothing, the warning yellow when it would, ticked or not, and it stays.
  it.each([
    {
      what: "one unpushed commit",
      answer: offer({ name: "dux/s1", origin: "dux" }, [], {
        current_unpushed: { count: 1, has_remote_refs: true },
      }),
      says: "1 commit on dux/s1 isn't pushed anywhere.",
      chips: ["dux/s1"],
      tone: "warning",
    },
    {
      what: "several unpushed commits",
      answer: offer({ name: "dux/s1", origin: "dux" }, [], {
        current_unpushed: { count: 3, has_remote_refs: true },
      }),
      says: "3 commits on dux/s1 aren't pushed anywhere.",
      chips: ["dux/s1"],
      tone: "warning",
    },
    {
      what: "two branches with nothing unpushed",
      answer: offer({ name: "dux/s1", origin: "dux" }, [
        { name: "spike", origin: "dux", oid: OID_B },
      ]),
      says: "No unpushed work on dux/s1 or spike.",
      chips: ["dux/s1", "spike"],
      tone: "neutral",
    },
    {
      what: "two branches where only the other one holds unpushed commits",
      answer: offer(
        { name: "dux/s1", origin: "dux" },
        [{ name: "spike", origin: "dux", oid: OID_B }],
        {
          others_unpushed: { count: 2, has_remote_refs: true },
          both_unpushed: { count: 2, has_remote_refs: true },
        },
      ),
      says: "2 commits on spike aren't pushed anywhere.",
      chips: ["spike"],
      tone: "warning",
    },
    {
      what: "three branches with nothing unpushed",
      answer: offer({ name: "dux/s1", origin: "dux" }, [
        { name: "spike", origin: "dux", oid: OID_B },
        { name: "fix", origin: "dux", oid: OID_C },
      ]),
      says: "No unpushed work on any of the 3 branches.",
      chips: [],
      tone: "neutral",
    },
    {
      what: "a repository with no remote",
      answer: offer({ name: "dux/s1", origin: "dux" }, [], {
        current_unpushed: { count: 1, has_remote_refs: false },
      }),
      says: "1 commit on dux/s1 is on no other branch, and this repository has no remote.",
      chips: ["dux/s1"],
      tone: "warning",
    },
  ])("states the answer for $what in the $tone tone, and keeps it", async ({ answer, says, chips, tone }) => {
    vi.useFakeTimers()
    try {
      branchUnpushed.mockResolvedValue(answer)
      seed("s1", [session1])
      render(<DeleteSessionDialog />)
      await act(async () => {})
      const pill = screen.getByRole("status")
      expect(pill.textContent).toBe(says)
      expect(chipsIn(pill)).toEqual(chips)
      // The box lays its chips out as the shared chip does everywhere else: it
      // carries no rule of its own for the chip's display, line height or margin.
      for (const el of [pill, ...pill.querySelectorAll("*")]) {
        expect(el.getAttribute("class") ?? "").not.toContain("inline-code")
      }
      // No green anywhere: neutral is the app's grey, a loss its warning yellow.
      expect(pill.outerHTML).not.toContain("dux-success")
      const classes = pill.className.split(/\s+/)
      if (tone === "warning") expect(classes).toContain("bg-dux-warning/10")
      else expect(pill.outerHTML).not.toContain("dux-")
      // The tone is never the only sign: the icon says it too.
      expect(pill.querySelector("svg")!.getAttribute("class")).toContain(
        tone === "warning" ? "lucide-circle-alert" : "lucide-check",
      )
      act(() => vi.advanceTimersByTime(5000))
      expect(screen.getByRole("status")).toBe(pill)
    } finally {
      vi.useRealTimers()
    }
  })

  it("keeps the warning pill when git could not count the unpushed commits", async () => {
    vi.useFakeTimers()
    try {
      branchUnpushed.mockResolvedValue(
        offer({ name: "dux/s1", origin: "dux" }, [], {
          current_unpushed: null,
          current_unpushed_error: "git rev-list failed",
        }),
      )
      seed("s1", [session1])
      render(<DeleteSessionDialog />)
      await act(async () => {})
      act(() => vi.advanceTimersByTime(5000))
      const pill = screen.getByRole("status")
      expect(pill.textContent).toBe(
        "dux could not count the unpushed commits on dux/s1 (git rev-list failed); check it before deleting it.",
      )
      expect(pill.className.split(/\s+/)).toContain("bg-dux-warning/10")
    } finally {
      vi.useRealTimers()
    }
  })

  // A box whose loss git could not count cannot be answered: it is disabled
  // and unticked even for a branch dux made, the delete keeps that branch as
  // a failed check, and the reason is said once, in the pill.
  it("disables and unticks a box whose unpushed count failed, and keeps its branch", async () => {
    branchUnpushed.mockResolvedValue(
      offer({ name: "dux/s1", origin: "dux" }, [], {
        current_unpushed: null,
        current_unpushed_error: "git rev-list failed",
        both_unpushed: null,
        both_unpushed_error: "git rev-list failed",
      }),
    )
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    tickWorktree()
    await waitFor(() =>
      expect(screen.getByRole("status").textContent).toMatch(/could not count/),
    )
    expect(currentBox().getAttribute("aria-disabled")).toBe("true")
    expect(currentBox().getAttribute("aria-checked")).toBe("false")
    expect(screen.getAllByText(/could not count/)).toHaveLength(1)
    fireEvent.click(currentBox())
    expect(currentBox().getAttribute("aria-checked")).toBe("false")
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    expect(deleteSession).toHaveBeenCalledWith(
      "s1",
      true,
      {
        current: { delete: false, branches: [], unchecked: "failed" },
        others: { delete: false, branches: [], unchecked: "not_offered" },
      },
      null,
        null,
    )
  })

  // Only the box whose own count failed is disabled; the other still answers,
  // and the pill names only the branch it could not count.
  it("disables only the box whose count failed", async () => {
    branchUnpushed.mockResolvedValue(
      offer(
        { name: "dux/s1", origin: "dux" },
        [{ name: "spike", origin: "dux", oid: OID_B }],
        {
          others_unpushed: null,
          others_unpushed_error: "git rev-list failed",
        },
      ),
    )
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    tickWorktree()
    await waitFor(() => expect(othersBox()).toBeTruthy())
    expect(screen.getByRole("status").textContent).toBe(
      "dux could not count the unpushed commits on spike (git rev-list failed); check it before deleting it.",
    )
    expect(othersBox()!.getAttribute("aria-disabled")).toBe("true")
    expect(othersBox()!.getAttribute("aria-checked")).toBe("false")
    expect(currentBox().getAttribute("aria-disabled")).not.toBe("true")
    expect(currentBox().getAttribute("aria-checked")).toBe("true")
    expect(screen.getAllByText(/could not count/)).toHaveLength(1)
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    expect(deleteSession).toHaveBeenCalledWith(
      "s1",
      true,
      {
        current: {
          delete: true,
          branches: [{ name: "dux/s1", oid: OID_A }],
          offered: ["dux/s1"],
        },
        others: { delete: false, branches: [], unchecked: "failed" },
      },
      null,
        null,
    )
  })

  // The count for both boxes together is the one a tick of both needs, so a
  // failure there disables both.
  it("disables both boxes when only their joint count failed", async () => {
    branchUnpushed.mockResolvedValue(
      offer(
        { name: "dux/s1", origin: "dux" },
        [{ name: "spike", origin: "dux", oid: OID_B }],
        { both_unpushed: null, both_unpushed_error: "git rev-list failed" },
      ),
    )
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    tickWorktree()
    await waitFor(() => expect(othersBox()).toBeTruthy())
    expect(currentBox().getAttribute("aria-disabled")).toBe("true")
    expect(othersBox()!.getAttribute("aria-disabled")).toBe("true")
    expect(screen.getAllByText(/could not count/)).toHaveLength(1)
  })

  it("asks git about the branches when the dialog opens, once for the whole open", async () => {
    vi.useFakeTimers()
    try {
      seed("s1", [session1])
      render(<DeleteSessionDialog />)
      expect(branchUnpushed).toHaveBeenCalledWith("s1")
      await act(async () => {})
      act(() => vi.advanceTimersByTime(3000))
      // A later answer would show: the ticks below must keep the first one.
      branchUnpushed.mockResolvedValue(offer({ name: "dux/s1", origin: "before" }))
      tickWorktree()
      tickWorktree()
      tickWorktree()
      await act(async () => {})
      expect(currentBox().getAttribute("aria-checked")).toBe("true")
      expect(screen.queryByText(/This branch existed before the agent\./)).toBeNull()
      expect(screen.getByRole("status").textContent).toBe("No unpushed work on dux/s1.")
    } finally {
      vi.useRealTimers()
    }
  })

  it("forgets the answers and the offer on reopen", async () => {
    vi.useFakeTimers()
    try {
      seed("s1", [session1, session2])
      const { rerender } = render(<DeleteSessionDialog />)
      tickWorktree()
      await act(async () => {})
      expect(currentBox().getAttribute("aria-checked")).toBe("true")
      fireEvent.click(currentBox())
      fireEvent.click(screen.getByRole("button", { name: "Cancel" }))
      seed(null, [session1, session2])
      rerender(<DeleteSessionDialog />)

      branchUnpushed.mockReturnValue(new Promise(() => {}))
      seed("s2", [session1, session2])
      rerender(<DeleteSessionDialog />)
      expect(screen.getByRole("status").textContent).toBe(
        "Looking for unpushed work on the branches…",
      )
      tickWorktree()
      expect(
        screen
          .getByRole("checkbox", { name: "Also delete the branch dux/s2" })
          .getAttribute("aria-disabled"),
      ).toBe("true")
    } finally {
      vi.useRealTimers()
    }
  })

  // With the worktree kept there is no branch offer on screen at all, so the
  // request must carry no branch answer either: an answer nobody was asked for
  // is the server deciding on a click that never happened.
  //
  // Refused because a browser is watching the agent, the dialog stays open,
  // names who as chips, puts focus back on Cancel and offers Delete anyway,
  // which goes ahead over them.
  it("sends no branch answer when the worktree is kept, and goes ahead over who is attached only once they are named", async () => {
    seed("s1", [
      { ...session1, tabs: [{ id: "s1-slot", provider: "claude" }] },
    ])
    deleteSession.mockResolvedValueOnce([
      {
        surface: "browser",
        device: "Mozilla/5.0 (X11; Linux x86_64; rv:126.0) Gecko/20100101 Firefox/126.0",
        address: "10.0.0.7",
        verified: false,
        driving: false,
        target: { kind: "tab", id: "s1-slot", agent: "s1" },
        key: "k-firefox",
      },
    ])
    render(<DeleteSessionDialog />)
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    expect(deleteSession).toHaveBeenCalledWith("s1", false, null, null, null)

    const override = await screen.findByRole("button", { name: "Delete anyway" })
    expect(closeDelete).not.toHaveBeenCalled()
    expect(document.activeElement).toBe(
      screen.getByRole("button", { name: "Cancel" }),
    )
    const who = screen.getByText((_, el) => el?.tagName === "LI")
    expect(chipsIn(who)).toEqual(["Firefox on Linux", "Claude", "quacky-mallard"])
    expect(who.textContent).toContain("at 10.0.0.7 (unverified), lost its connection while in tab")

    // The second click of the double click that was refused lands on the
    // override and must not go ahead.
    fireEvent.click(override, { detail: 2 })
    expect(deleteSession).toHaveBeenCalledTimes(1)

    deleteSession.mockResolvedValueOnce(null)
    fireEvent.click(override)
    // The override goes ahead over exactly who it showed.
    expect(deleteSession).toHaveBeenLastCalledWith("s1", false, null, ["k-firefox"], null)
    await vi.waitFor(() => expect(closeDelete).toHaveBeenCalled())
  })

  // A refusal that arrives after its dialog was cancelled belongs to nobody:
  // the next agent's dialog names nobody and its first confirm is a plain one.
  it("ignores a refusal that arrives after the dialog moved on to another agent", async () => {
    seed("s1", [session1, session2])
    let answerLate: (blockers: unknown) => void = () => {}
    deleteSession.mockImplementationOnce(
      () => new Promise((resolve) => (answerLate = resolve)) as never,
    )
    const { rerender } = render(<DeleteSessionDialog />)
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }))
    seed(null, [session1, session2])
    rerender(<DeleteSessionDialog />)

    answerLate([
      {
        surface: "browser",
        device: null,
        address: "10.0.0.7",
        verified: false,
        driving: false,
        target: { kind: "tab", id: "s1-slot", agent: "s1" },
        key: "k-late",
      },
    ])
    seed("s2", [session1, session2])
    rerender(<DeleteSessionDialog />)
    await new Promise((resolve) => setTimeout(resolve, 0))

    expect(screen.queryByRole("button", { name: "Delete anyway" })).toBeNull()
    const confirm = screen.getByRole("button", { name: "Delete" })
    expect((confirm as HTMLButtonElement).disabled).toBe(false)
    deleteSession.mockResolvedValueOnce(null)
    fireEvent.click(confirm)
    expect(deleteSession).toHaveBeenLastCalledWith("s2", false, null, null, null)
  })

  // THE PIN. There is no worktree to remove and no branch to delete, so the
  // checkbox is not merely unchecked, it does not exist: the offer cannot be
  // rendered, so it cannot be ticked. The copy says the folder is untouched,
  // because "removes the agent from dux" alone reads as though something on
  // disk went with it.
  it("offers no worktree checkbox and asks git nothing for a standalone agent, and says the folder is untouched", () => {
    seed("sa1", [
      {
        id: "sa1",
        title: "notes",
        workspace: {
          kind: "folder",
          folder_path: "/home/someone/notes",
          folder_label: "~/notes",
          repo_status: "no_repo",
          quiet_reason: "This folder has no git repository.",
        },
      },
    ])
    render(<DeleteSessionDialog />)
    expect(screen.queryByRole("checkbox")).toBeNull()
    expect(screen.queryByRole("status")).toBeNull()
    expect(branchUnpushed).not.toHaveBeenCalled()
    expect(screen.getByText(/left untouched/i)).toBeTruthy()
    expect(screen.getByText(/~\/notes/)).toBeTruthy()
  })

  // And the request that reaches the server must never ask for the removal:
  // the default is false, and with no control to flip it there is no way for
  // it to become true.
  it("never asks the server to remove a standalone agent's folder", () => {
    seed("sa1", [
      {
        id: "sa1",
        title: "notes",
        workspace: {
          kind: "folder",
          folder_path: "/home/someone/notes",
          folder_label: "~/notes",
          repo_status: "working_repo",
          quiet_reason: "",
        },
      },
    ])
    render(<DeleteSessionDialog />)
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    expect(deleteSession).toHaveBeenCalledWith("sa1", false, null, null, null)
  })

  // A worktree the person made and its branch are never dux's to delete, so
  // neither box exists and git is not asked about the branch.
  it("offers no box for an agent in a worktree the person made, and never asks to remove it", () => {
    seed("se1", [
      {
        id: "se1",
        title: null,
        workspace: {
          kind: "external",
          project_id: "p1",
          branch_name: "spike",
          initial_branch: "spike",
          source_branch: "main",
          worktree_path: "/home/someone/src/app-spike",
          worktree_label: "~/src/app-spike",
          repo_status: "working_repo",
          quiet_reason: "",
          no_branch_checked_out: false,
        },
      },
    ])
    render(<DeleteSessionDialog />)
    expect(screen.queryByRole("checkbox")).toBeNull()
    const stays = paragraph(/^Its worktree/)
    expect(stays.textContent).toBe(
      "Its worktree ~/src/app-spike and its branch spike stay as they are: you made them, and dux never removes either.",
    )
    expect(chipsIn(stays)).toEqual(["~/src/app-spike", "spike"])
    expect(branchUnpushed).not.toHaveBeenCalled()
    expect(folderFiles).not.toHaveBeenCalled()
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    expect(deleteSession).toHaveBeenCalledWith("se1", false, null, null, null)
  })

  const madeFolder = {
    id: "sa2",
    title: "talk-to-me",
    workspace: {
      kind: "folder",
      folder_path: "/home/someone/.config/dux/agents/talk-to-me",
      folder_label: "~/.config/dux/agents/talk-to-me",
      created_by_dux: true,
      repo_status: "no_repo",
      quiet_reason: "",
    },
  }

  it("offers to delete a folder dux created, ticked, naming the folder", async () => {
    seed("sa2", [madeFolder])
    render(<DeleteSessionDialog />)
    const box = screen.getByRole("checkbox", { name: /Also delete its folder/ })
    expect(box.getAttribute("aria-checked") ?? String((box as HTMLInputElement).checked)).toBe(
      "true",
    )
    expect(screen.getByText("~/.config/dux/agents/talk-to-me")).toBeTruthy()
    await act(async () => {})
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    expect(deleteSession).toHaveBeenCalledWith("sa2", false, null, null, true)
  })

  it("keeps the folder dux created when its box is unticked", async () => {
    seed("sa2", [madeFolder])
    render(<DeleteSessionDialog />)
    fireEvent.click(screen.getByRole("checkbox", { name: /Also delete its folder/ }))
    await act(async () => {})
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    expect(deleteSession).toHaveBeenCalledWith("sa2", false, null, null, false)
  })

  it("offers no folder box while another agent uses the folder dux created, names it, and keeps the folder", async () => {
    folderFiles.mockResolvedValue({
      created_by_dux: true,
      files: { state: "counted", count: 7 },
      shared_with: "second-look",
    })
    seed("sa2", [madeFolder])
    render(<DeleteSessionDialog />)
    const said = await waitFor(() =>
      paragraph(/stays, because agent second-look also uses it\./),
    )
    expect(chipsIn(said)).toEqual(["~/.config/dux/agents/talk-to-me", "second-look"])
    expect(screen.queryByRole("checkbox")).toBeNull()
    expect(screen.queryByText(/The folder holds/)).toBeNull()
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    expect(deleteSession).toHaveBeenCalledWith("sa2", false, null, null, false)
  })

  it("says how many files go with the folder while its box is ticked", async () => {
    folderFiles.mockResolvedValue({ created_by_dux: true, files: { state: "counted", count: 7 } })
    seed("sa2", [madeFolder])
    render(<DeleteSessionDialog />)
    const warning = await screen.findByText("The folder holds 7 files. They will be deleted with it.")
    // Like the other two warnings that hang on a box, the worktree's files and
    // the branch's commits, it is the box's own red text, not a callout.
    expect(warning.tagName).toBe("P")
    expect(warning.className).toContain("text-destructive")
    expect(warning.closest("[role=note]")).toBeNull()
    fireEvent.click(screen.getByRole("checkbox", { name: /Also delete its folder/ }))
    expect(screen.queryByText(/The folder holds/)).toBeNull()
  })

  it("shows a failed folder-files read with dux's sentence and chips once instead of ignoring it", async () => {
    const failed = [
      "dux could not inspect ",
      chip("~/.config/dux/agents/talk-to-me"),
      ": engine stopped.",
    ]
    folderFiles.mockRejectedValue(
      new SessionsApiError(
        "dux could not inspect ~/.config/dux/agents/talk-to-me: engine stopped.",
        503,
        null,
        {
          ...answerRead(null),
          kind: "no-answer",
          reason: "not-sent",
          said: failed,
        },
      ),
    )
    seed("sa2", [madeFolder])
    render(<DeleteSessionDialog />)
    const text = "dux could not inspect ~/.config/dux/agents/talk-to-me: engine stopped."
    const block = await waitFor(() => {
      const matches = screen.getAllByText(
        (_, el) => el?.textContent === text && el.querySelector("svg") !== null,
      )
      expect(matches.length).toBeGreaterThan(0)
      return matches.at(-1)!
    })
    expect(chipsIn(block)).toEqual(["~/.config/dux/agents/talk-to-me"])
    expect(block.querySelector("svg")?.getAttribute("class")).toContain("lucide-circle-alert")
    fireEvent.click(screen.getByRole("checkbox", { name: /Also delete its folder/ }))
    expect(screen.queryByText((_, el) => el?.textContent === text)).toBeNull()
  })

  it("offers no folder box for a folder the user chose, and says it stays", () => {
    seed("sa1", [
      {
        id: "sa1",
        title: "notes",
        workspace: {
          kind: "folder",
          folder_path: "/home/someone/notes",
          folder_label: "~/notes",
          created_by_dux: false,
          repo_status: "working_repo",
          quiet_reason: "",
        },
      },
    ])
    render(<DeleteSessionDialog />)
    expect(screen.queryByRole("checkbox")).toBeNull()
    expect(paragraph(/never moves or removes a folder you chose/)).toBeTruthy()
    expect(folderFiles).not.toHaveBeenCalled()
  })

  // The checkbox state outlives one open: the dialog stays mounted. A box ticked
  // for a managed agent and then reopened on a standalone one would send
  // `delete_worktree: true` for an agent that has no worktree, which the server
  // refuses out loud, with no control on screen to clear it.
  it("does not carry a ticked worktree box over to a standalone agent", () => {
    const standalone = {
      id: "sa1",
      title: "notes",
      workspace: {
        kind: "folder",
        folder_path: "/home/someone/notes",
        folder_label: "~/notes",
        repo_status: "working_repo",
        quiet_reason: "",
      },
    }
    seed("s1", [session1, standalone])
    const { rerender } = render(<DeleteSessionDialog />)
    fireEvent.click(screen.getByRole("checkbox"))

    seed("sa1", [session1, standalone])
    rerender(<DeleteSessionDialog />)
    fireEvent.click(screen.getByRole("button", { name: "Delete" }))
    expect(deleteSession).toHaveBeenCalledWith("sa1", false, null, null, null)
  })

  // Deleting ends the agent's row, so it cannot be confirmed over a row this
  // device does not drive.
  it("cannot delete an agent whose row this device does not drive", async () => {
    const { RowReasonContext } = await import("@/components/modal/rowReason")
    const { useRowChangeReason } = await import("@/hooks/use-agent-active-elsewhere")
    const { registerPaneCover, agentRowKey } = await import("@/lib/paneCover")
    seed("s1", [session1])
    const retire = registerPaneCover("pty-s1", "card", { row: agentRowKey("s1"), driver: "nobody" })
    try {
      render(
        <RowReasonContext.Provider value={useRowChangeReason}>
          <DeleteSessionDialog />
        </RowReasonContext.Provider>,
      )
      const button = screen.getByRole("button", { name: "Delete" }) as HTMLButtonElement
      expect(button.disabled).toBe(true)
      fireEvent.click(button)
      expect(deleteSession).not.toHaveBeenCalled()
    } finally {
      retire()
    }
  })

  it("calls closeDelete when the session vanishes mid-open", () => {
    seed("s1", [session1])
    const { rerender } = render(<DeleteSessionDialog />)
    seed("s1", [])
    rerender(<DeleteSessionDialog />)
    expect(closeDelete).toHaveBeenCalled()
  })

  it("resets the checkbox on a vanish-close, so reopening for another session is unchecked", () => {
    seed("s1", [session1])
    const { rerender } = render(<DeleteSessionDialog />)

    const checkbox = screen.getByRole("checkbox")
    fireEvent.click(checkbox)
    expect(checkbox.getAttribute("aria-checked")).toBe("true")

    // The session vanishes mid-open, the dialog closes.
    seed("s1", [])
    rerender(<DeleteSessionDialog />)
    expect(closeDelete).toHaveBeenCalled()

    // Reopen for another existing session; the checkbox must render unchecked.
    seed("s2", [session2])
    rerender(<DeleteSessionDialog />)
    expect(paragraph(/^This removes the agent session wobbly-duckling/)).toBeTruthy()
    const reopenedCheckbox = screen.getByRole("checkbox")
    expect(reopenedCheckbox.getAttribute("aria-checked")).toBe("false")
  })
})

// Every name the dialog shows is the shared chip, and the chip stands in for
// quotes around a name.
describe("DeleteSessionDialog names", () => {
  it("chips the agent's name in the opening sentence", () => {
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    const opening = paragraph(/This removes the agent session/)
    expect(opening.textContent).toBe(
      "This removes the agent session quacky-mallard from dux.",
    )
    expect(chipsIn(opening)).toEqual(["quacky-mallard"])
  })

  it("chips every branch in both boxes' labels and warnings", async () => {
    branchUnpushed.mockResolvedValue(
      offer(
        { name: "develop", origin: "before" },
        [
          { name: "a", origin: "before", oid: OID_B },
          { name: "b", origin: "unknown", oid: OID_C },
        ],
        {
          current_unpushed: null,
          current_unpushed_error: "fatal: bad object",
        },
      ),
    )
    seed("s1", [session1])
    render(<DeleteSessionDialog />)
    tickWorktree()
    await waitFor(() => expect(othersBox()).toBeTruthy())
    const current = document.querySelector('label[for="delete-branch"]') as HTMLElement
    expect(chipsIn(current)).toEqual(["develop"])
    const others = document.querySelector(
      'label[for="delete-other-branches"]',
    ) as HTMLElement
    expect(others.textContent).toBe(
      "Also delete the other branches this agent was on: a and b",
    )
    expect(chipsIn(others)).toEqual(["a", "b"])
    // A count git could not make is said in the pill alone.
    expect(chipsIn(screen.getByRole("status"))).toEqual(["develop"])
    expect(chipsIn(paragraph(/existed before the agent\. dux cannot tell when/)))
      .toEqual(["a", "b"])
  })

  it("chips a standalone agent's folder with no quotes around it", () => {
    seed("sa1", [
      {
        id: "sa1",
        title: "notes",
        workspace: {
          kind: "folder",
          folder_path: "/home/someone/notes",
          folder_label: "~/notes",
          repo_status: "no_repo",
          quiet_reason: "This folder has no git repository.",
        },
      },
    ])
    render(<DeleteSessionDialog />)
    const folder = paragraph(/Its folder/)
    expect(chipsIn(folder)).toEqual(["~/notes"])
    expect(folder.textContent).toContain("Its folder ~/notes is left untouched")
  })
})
