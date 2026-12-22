// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react"

import { chip } from "@/lib/prose"
import type { DuxState } from "@/lib/store"
import { calloutAround } from "@/test/callout"
import { holdCloseAnimations } from "@/test/closeAnimation"
import { duxAnswer, goneAnswer } from "@/test/duxAnswer"
import type { Spine } from "@/lib/types"

// Journeys through "Change base branch…" with the REAL store and dialog: only
// the HTTP boundary (fetch) is stubbed, and the spine is overlaid on the
// store's own state because it normally arrives over the events socket.
let spine: Spine
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: (): DuxState => ({ ...actual.useDux(), spine }),
  }
})

type Call = { url: string; method: string; body: string | undefined }
let calls: Call[] = []
// What the branch listing route answers, and when: a test that wants to see
// the loading state holds the reply until it releases it.
let listing: { status: number; body: unknown; response?: Response }
let hold: Promise<void> = Promise.resolve()
// When set, each listing request takes the next of these in turn instead,
// each answering whenever its own `hold` settles.
let queued: { hold: Promise<void>; body: unknown }[] = []
// What each base-branch change answers in turn, when it settles; left empty,
// a change answers 204.
let baseBranchAnswers: Promise<Response>[] = []

function installStubs() {
  const mem = new Map<string, string>()
  vi.stubGlobal("localStorage", {
    getItem: (k: string) => mem.get(k) ?? null,
    setItem: (k: string, v: string) => void mem.set(k, String(v)),
    removeItem: (k: string) => void mem.delete(k),
    clear: () => mem.clear(),
  })
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      const method = init?.method ?? "GET"
      calls.push({ url: String(url), method, body: init?.body as string })
      if (String(url).endsWith("/branches")) {
        const next = queued.shift()
        if (next) {
          await next.hold
          return new Response(JSON.stringify(next.body), { status: 200 })
        }
        await hold
        if (listing.response) return listing.response
        const text =
          typeof listing.body === "string"
            ? listing.body
            : JSON.stringify(listing.body)
        return new Response(text, { status: listing.status })
      }
      const answer = String(url).endsWith("/base-branch") ? baseBranchAnswers.shift() : undefined
      if (answer) return answer
      return new Response(null, { status: 204 })
    }),
  )
}
installStubs()

const store = await import("@/lib/store")
const { ChangeBaseBranchDialog } = await import("./ChangeBaseBranchDialog")

function seedSpine(projects: unknown[] = [acme()]) {
  spine = {
    projects,
    sessions: [
      {
        id: "a1",
        title: "fix-login",
        workspace: {
          kind: "managed",
          project_id: "p1",
          branch_name: "develop",
          worktree_path: "/wt/fix-login",
        },
      },
    ],
    terminals: [],
    sidebar: { groups: [], agentless_start: null },
  } as unknown as Spine
}

function acme(extra: object = {}) {
  return {
    id: "p1",
    name: "acme",
    path: "/code/acme",
    path_missing: false,
    leading_branch: "main",
    ...extra,
  }
}

const BRANCHES = {
  branches: [
    { name: "main", location: "local", held_by: null },
    { name: "develop", location: "local", held_by: "/wt/fix-login" },
    { name: "old-work", location: "local", held_by: "/elsewhere/wt" },
    { name: "release", location: "remote", held_by: null },
  ],
  fetched: true,
}

function branchRow(name: string): HTMLButtonElement {
  const found = screen
    .getAllByTestId("branch-row")
    .find((row) => row.getAttribute("data-branch") === name)
  if (!found) throw new Error(`no branch row ${name}`)
  return found as HTMLButtonElement
}

async function openFor(projectId = "p1") {
  const view = render(<ChangeBaseBranchDialog />)
  act(() => store.openChangeBaseBranch(projectId))
  await screen.findAllByTestId("branch-row")
  return view
}

beforeEach(() => {
  installStubs()
  calls = []
  hold = Promise.resolve()
  queued = []
  baseBranchAnswers = []
  listing = { status: 200, body: BRANCHES }
  seedSpine()
})

afterEach(() => {
  act(() => store.closeChangeBaseBranch())
  cleanup()
  vi.unstubAllGlobals()
})

describe("ChangeBaseBranchDialog", () => {
  it("keeps the branches on screen while it closes, rather than the loading line", async () => {
    await openFor()
    holdCloseAnimations()
    fireEvent.click(screen.getByRole("button", { name: "Close" }))
    expect(store.getSnapshot().changeBaseBranchTarget).toBeNull()
    expect(screen.queryByText(/Fetching origin/)).toBeNull()
    expect(screen.getAllByTestId("branch-row").length).toBe(4)
  })

  it("shows that it is loading until the listing lands", async () => {
    let release = () => {}
    hold = new Promise((resolve) => (release = resolve))
    render(<ChangeBaseBranchDialog />)
    act(() => store.openChangeBaseBranch("p1"))
    expect(screen.getByText(/Fetching origin/)).toBeTruthy()
    release()
    await screen.findAllByTestId("branch-row")
    expect(screen.queryByText(/Fetching origin/)).toBeNull()
    expect(calls[0]).toMatchObject({
      method: "GET",
      url: "/api/v1/projects/p1/branches",
    })
  })

  it("lists the branches, marks the base, and disables held ones naming the holder", async () => {
    await openFor()
    expect(
      screen.getAllByTestId("branch-row").map((r) => r.getAttribute("data-branch")),
    ).toEqual(["main", "develop", "old-work", "release"])
    expect(branchRow("main").textContent).toContain("current base")
    expect(branchRow("release").textContent).toContain("only on origin")
    // Held by an agent's worktree: named by the agent.
    expect(branchRow("develop").disabled).toBe(true)
    expect(branchRow("develop").textContent).toContain("in use by fix-login")
    // Held by a worktree no agent owns: named by its folder.
    expect(branchRow("old-work").disabled).toBe(true)
    expect(branchRow("old-work").textContent).toContain(
      "checked out at /elsewhere/wt",
    )
    expect(branchRow("release").disabled).toBe(false)
    // The holder is a name in a sentence, so it is the shared chip.
    expect(branchRow("develop").querySelector("code")?.textContent).toBe(
      "fix-login",
    )
    expect(branchRow("old-work").querySelector("code")?.textContent).toBe(
      "/elsewhere/wt",
    )
    expect(screen.queryByText(/Not fetched from origin/)).toBeNull()
  })

  it("says so when there is no base recorded yet", async () => {
    seedSpine([acme({ leading_branch: null })])
    await openFor()
    expect(screen.getByText(/No base branch is recorded yet/)).toBeTruthy()
    expect(branchRow("main").textContent).not.toContain("current base")
  })

  it("shows the fetch note when origin could not be fetched", async () => {
    listing = {
      status: 200,
      body: { ...BRANCHES, fetched: false, fetch_error: "timed out after 15s" },
    }
    await openFor()
    // The list may be out of date, which bears on the pick: a warning callout,
    // standing (a note, not announced).
    const read = calloutAround(
      screen.getByText("Not fetched from origin just now: timed out after 15s."),
    )
    expect(read?.tone).toBe("warning")
    expect(read?.role).toBe("note")
    // Pinned under the search on a computer.
    expect(read?.element.closest('[data-slot="modal-toolbar"]')).not.toBeNull()
  })

  // Pinned, a git error of several lines would leave a short phone a sliver of
  // list; on a phone it is the first thing in the list, which scrolls.
  it("puts the fetch note at the top of the list on a phone, not in a pinned toolbar", async () => {
    const width = window.innerWidth
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 390 })
    try {
      listing = {
        status: 200,
        body: { ...BRANCHES, fetched: false, fetch_error: "timed out after 15s" },
      }
      await openFor()
      const read = calloutAround(
        screen.getByText("Not fetched from origin just now: timed out after 15s."),
      )
      expect(read?.tone).toBe("warning")
      expect(read?.element.closest('[data-slot="modal-body"]')).not.toBeNull()
      expect(document.querySelector('[data-slot="modal-toolbar"]')).toBeNull()
    } finally {
      Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width })
    }
  })

  it("says why inside the dialog when the branches cannot be listed", async () => {
    listing = {
      status: 500,
      body: 'Couldn\'t list the branches of project "acme": boom',
    }
    render(<ChangeBaseBranchDialog />)
    act(() => store.openChangeBaseBranch("p1"))
    expect(
      await screen.findByText('Couldn\'t list the branches of project "acme": boom'),
    ).toBeTruthy()
    const alert = screen.getByRole("alert")
    expect(alert.textContent).toBe('Couldn\'t list the branches of project "acme": boom')
    expect(alert.querySelector("svg")?.getAttribute("aria-hidden")).toBe("true")
  })

  it("shows dux's 500 failed sentence with project chip and never an empty branch list on 503", async () => {
    listing = {
      status: 500,
      body: null,
      response: duxAnswer(
        500,
        { "x-dux-reason": "failed" },
        ["dux could not list the branches of ", chip("acme"), ": git broke."],
      ),
    }
    seedSpine()
    render(<ChangeBaseBranchDialog />)
    act(() => store.openChangeBaseBranch("p1"))
    const alert = await screen.findByRole("alert")
    expect(alert.textContent).toBe("dux could not list the branches of acme: git broke.")
    expect(alert.querySelector("code")?.textContent).toBe("acme")
    expect(screen.queryByText(/no branches to switch to/i)).toBeNull()
  })

  it("narrows the branches by search", async () => {
    await openFor()
    fireEvent.change(screen.getByLabelText("Search branches"), {
      target: { value: "rel" },
    })
    expect(
      screen.getAllByTestId("branch-row").map((r) => r.getAttribute("data-branch")),
    ).toEqual(["release"])
    expect(screen.getByText("rel").tagName).toBe("MARK")
  })

  it("picks the first pickable match on Enter, skipping a held branch", async () => {
    await openFor()
    const search = screen.getByLabelText("Search branches")
    fireEvent.change(search, { target: { value: "e" } })
    expect(
      screen.getAllByTestId("branch-row").map((r) => r.getAttribute("data-branch")),
    ).toEqual(["develop", "release"])
    fireEvent.keyDown(search, { key: "Enter" })
    const body = await screen.findByText(/This switches the source checkout for/)
    expect(body.textContent).toContain("After the switch, they branch from release.")
  })

  it("confirms with the shared prose and posts the choice", async () => {
    await openFor()
    fireEvent.click(branchRow("release"))

    const body = await screen.findByText(/This switches the source checkout for/)
    expect(body.textContent).toBe(
      "This switches the source checkout for acme to release, moving HEAD in the shared repository. New worktrees branch from main now. After the switch, they branch from release.",
    )
    expect([...body.querySelectorAll("code")].map((c) => c.textContent)).toEqual(
      ["acme", "release", "main", "release"],
    )

    fireEvent.click(screen.getByRole("button", { name: "Change base branch" }))
    await waitFor(() =>
      expect(
        calls.find((c) => c.method === "POST"),
      ).toMatchObject({
        url: "/api/v1/projects/p1/base-branch",
        body: JSON.stringify({ branch: "release" }),
      }),
    )
    await waitFor(() => expect(screen.queryByTestId("branch-row")).toBeNull())
    expect(screen.queryByText(/This switches the source checkout for/)).toBeNull()
  })

  // Through the real store and client: the confirm loads until dux answers; a
  // refusal leaves both dialogs up with dux's sentence in the confirm, and the
  // change dux takes to run on closes both.
  it("waits for dux's answer and keeps its refusal in the confirm", async () => {
    let refuse: (reply: Response) => void = () => {}
    baseBranchAnswers = [
      new Promise((resolve) => (refuse = resolve)),
      Promise.resolve(new Response(null, { status: 202 })),
    ]
    await openFor()
    fireEvent.click(branchRow("release"))
    const confirm = await screen.findByRole("button", { name: "Change base branch" })
    fireEvent.click(confirm)
    await waitFor(() => expect(confirm.getAttribute("aria-busy")).toBe("true"))
    fireEvent.click(confirm)
    refuse(
      new Response(
        JSON.stringify({ error: "refused", message: "The project folder has uncommitted changes." }),
        { status: 422, headers: { "x-dux-reason": "refused" } },
      ),
    )
    expect(await screen.findByText("The project folder has uncommitted changes.")).toBeTruthy()
    expect(screen.getAllByTestId("branch-row")).toHaveLength(4)
    expect(confirm.getAttribute("aria-busy")).toBeNull()

    fireEvent.click(confirm)
    await waitFor(() => expect(screen.queryByTestId("branch-row")).toBeNull())
    expect(calls.filter((c) => c.method === "POST")).toHaveLength(2)
  })

  it("closes when dux answers that the project no longer exists", async () => {
    baseBranchAnswers = [Promise.resolve(goneAnswer("project"))]
    await openFor()
    fireEvent.click(branchRow("release"))
    fireEvent.click(await screen.findByRole("button", { name: "Change base branch" }))
    await waitFor(() => expect(screen.queryByTestId("branch-row")).toBeNull())
    expect(calls.filter((c) => c.method === "POST")).toHaveLength(1)
  })

  it("returns to the list when the confirmation is cancelled", async () => {
    await openFor()
    fireEvent.click(branchRow("release"))
    await screen.findByText(/This switches the source checkout for/)
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }))
    expect(screen.queryByText(/This switches the source checkout for/)).toBeNull()
    expect(screen.getAllByTestId("branch-row")).toHaveLength(4)
    expect(calls.some((c) => c.method === "POST")).toBe(false)
  })

  it("drops a late reply from an earlier open of the same project", async () => {
    let releaseFirst = () => {}
    let releaseSecond = () => {}
    queued = [
      {
        hold: new Promise((resolve) => (releaseFirst = resolve)),
        body: {
          branches: [{ name: "stale", location: "local", held_by: null }],
          fetched: true,
        },
      },
      {
        hold: new Promise((resolve) => (releaseSecond = resolve)),
        body: {
          branches: [{ name: "fresh", location: "local", held_by: null }],
          fetched: true,
        },
      },
    ]
    render(<ChangeBaseBranchDialog />)
    act(() => store.openChangeBaseBranch("p1"))
    act(() => store.closeChangeBaseBranch())
    act(() => store.openChangeBaseBranch("p1"))

    releaseSecond()
    await screen.findAllByTestId("branch-row")
    await act(async () => {
      releaseFirst()
      await new Promise((resolve) => setTimeout(resolve, 0))
    })
    expect(
      screen.getAllByTestId("branch-row").map((r) => r.getAttribute("data-branch")),
    ).toEqual(["fresh"])
  })

  it("closes itself when the project vanishes", async () => {
    const { rerender } = await openFor()
    seedSpine([])
    rerender(<ChangeBaseBranchDialog />)
    await waitFor(() => expect(screen.queryByTestId("branch-row")).toBeNull())
  })
})
