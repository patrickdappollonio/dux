// @vitest-environment jsdom
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react"
import { chip } from "@/lib/prose"
import { duxAnswer, goneAnswer } from "@/test/duxAnswer"
import { FakeWebSocket } from "@/test/fakeWebSocket"

// The dialog runs against the real store: what it promises is how typing, the
// destination and the submit answer each other, and the store is where that
// lives. Only the network is faked.

// Replies the fake server gives, in order; a held one is a promise the test
// settles when it wants the reply to land. Empty queues answer at once.
let projectReplies: (Response | Promise<Response>)[] = []
let nameReplies: (Response | Promise<Response>)[] = []
let browseReplies: (Response | Promise<Response>)[] = []
let posted: unknown[] = []
// What the folder check answers, in order, and what it was asked.
let destinationReplies: (Response | Promise<Response>)[] = []
let checked: unknown[] = []
let bootstrapBody: unknown = {}

function held() {
  let release: (r: Response) => void = () => {}
  const promise = new Promise<Response>((resolve) => {
    release = resolve
  })
  return { promise, release }
}

function reply(status: number, body: string) {
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => JSON.parse(body),
    text: async () => body,
    headers: { get: () => null },
  } as unknown as Response
}

// dux's answer to a clone it took: the clone's record, still running.
function started(id: string) {
  return reply(
    202,
    JSON.stringify({ id, kind: "project.add", state: "running", message: "", created: [], removed: [], parts: [] }),
  )
}

const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
  if (String(url).includes("/api/v1/auth/status")) {
    return new Response(
      JSON.stringify({ password_set: false, required_here: false, signed_in: false }),
      { status: 200, headers: { "content-type": "application/json" } },
    )
  }
  const u = String(url)
  if (u.endsWith("/api/v1/bootstrap")) {
    return reply(200, JSON.stringify(bootstrapBody))
  }
  if (u.endsWith("/api/v1/browse")) {
    return browseReplies.shift() ?? reply(200, JSON.stringify({ path: "/home/u", entries: [] }))
  }
  if (u.endsWith("/api/v1/agent-name")) {
    return nameReplies.shift() ?? reply(200, JSON.stringify({ name: "quacky-mallard" }))
  }
  // The record a started clone is followed through; these tests are about the
  // dialog, so it is one the server no longer knows.
  if (u.includes("/api/v1/operations/")) {
    return goneAnswer("operation")
  }
  if (u.endsWith("/api/v1/pull-requests/clone-destination")) {
    checked.push(JSON.parse(String(init?.body)))
    return (
      destinationReplies.shift() ??
      reply(200, JSON.stringify({ state: "free", path: "/home/u/widget" }))
    )
  }
  if (u.endsWith("/api/v1/projects") && init?.method === "POST") {
    posted.push(JSON.parse(String(init.body)))
    return projectReplies.shift() ?? started("op-1")
  }
  return reply(200, "{}")
})

const errors: string[] = []
// dux's own statuses that reached the page's notices.
const statuses: string[] = []
const infos: string[] = []
vi.mock("@/lib/notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/notify")>()
  return {
    ...actual,
    notifyError: (...args: Parameters<typeof actual.notifyError>) => {
      errors.push(actual.noticeText(args[0]))
      actual.notifyError(...args)
    },
    notifyInfo: (...args: Parameters<typeof actual.notifyInfo>) => {
      infos.push(actual.noticeText(args[0]))
      actual.notifyInfo(...args)
    },
    notifyStatus: (...args: Parameters<typeof actual.notifyStatus>) => {
      statuses.push(actual.noticeText(args[1]))
      actual.notifyStatus(...args)
    },
  }
})

let store: typeof import("@/lib/store")
let CloneProjectDialog: typeof import("./CloneProjectDialog").CloneProjectDialog

beforeAll(async () => {
  vi.stubGlobal("location", { host: "localhost:0", pathname: "/", search: "", hash: "" })
  vi.stubGlobal("localStorage", {
    getItem: () => null,
    setItem: () => {},
    removeItem: () => {},
  })
  vi.stubGlobal("WebSocket", FakeWebSocket)
  vi.stubGlobal("fetch", fetchMock)
  store = await import("@/lib/store")
  ;({ CloneProjectDialog } = await import("./CloneProjectDialog"))
})

beforeEach(() => {
  posted = []
  projectReplies = []
  nameReplies = []
  browseReplies = []
  destinationReplies = []
  checked = []
  errors.length = 0
  statuses.length = 0
  infos.length = 0
})

afterEach(() => {
  store.closeCloneProject()
  cleanup()
})

const address = () => screen.getByLabelText("Repository address") as HTMLInputElement
const destination = () => screen.getByLabelText("Destination folder") as HTMLInputElement
// "First agent's name (optional)" over a clone, "Agent name" over a pull request's offer.
const agentName = () => screen.getByLabelText(/^(First agent's name \(optional\)|Agent name)$/) as HTMLInputElement
const type = (field: HTMLElement, value: string) =>
  fireEvent.change(field, { target: { value } })

async function open() {
  store.openCloneProject()
  render(<CloneProjectDialog />)
  // The start folder arrives from the server; typing before it lands is fine,
  // and the destination catches up when it does.
  await waitFor(() => expect(store.getSnapshot().cloneProject?.startFolder).toBe("/home/u"))
}

describe("CloneProjectDialog", () => {
  it("fills the destination from the address until the destination is edited", async () => {
    await open()
    type(address(), "https://github.com/owner/repo.git")
    expect(destination().value).toBe("/home/u/repo")

    type(address(), "git@github.com:owner/other.git")
    expect(destination().value).toBe("/home/u/other")

    type(destination(), "/srv/checkouts/mine")
    type(address(), "https://github.com/owner/third.git")
    expect(destination().value).toBe("/srv/checkouts/mine")
  })

  it("fills the repository's folder for a page pasted from GitHub", async () => {
    await open()
    type(address(), "https://github.com/owner/repo/issues")
    expect(destination().value).toBe("/home/u/repo")
  })

  it("follows the GitHub hosts the server sends, until the destination is edited", async () => {
    await open()
    type(address(), "https://ghe.corp.example/owner/repo/issues")
    expect(destination().value).toBe("/home/u/issues")

    bootstrapBody = { macros: [], github_hosts: { kind: "hosts", hosts: ["ghe.corp.example"] } }
    await store.reloadMacrosDraft()
    await waitFor(() => expect(destination().value).toBe("/home/u/repo"))

    type(destination(), "/srv/mine")
    bootstrapBody = { macros: [], github_hosts: { kind: "hosts", hosts: [] } }
    await store.reloadMacrosDraft()
    expect(destination().value).toBe("/srv/mine")
  })

  it("fills the destination when the start folder lands after the address was typed", async () => {
    store.openCloneProject()
    render(<CloneProjectDialog />)
    type(address(), "https://github.com/owner/repo.git")
    await waitFor(() => expect(destination().value).toBe("/home/u/repo"))
  })

  it("posts the address, destination, agent name and the random-name choice, then closes", async () => {
    await open()
    type(address(), "https://github.com/owner/repo.git")
    type(agentName(), "fixer")
    fireEvent.click(screen.getByRole("button", { name: "Clone" }))

    await waitFor(() => expect(store.getSnapshot().cloneProject).toBeNull())
    expect(posted).toEqual([
      {
        path: "/home/u/repo",
        clone_url: "https://github.com/owner/repo.git",
        agent_name: "fixer",
        random_name: false,
      },
    ])
  })

  it("leaves a reopened dialog alone when an earlier dialog's reply lands late", async () => {
    const first = held()
    const second = held()
    const third = held()
    projectReplies = [first.promise, second.promise, third.promise]
    const clone = screen.getByRole.bind(screen, "button", { name: "Clone" })
    for (const name of ["first", "second", "third"]) {
      if (name !== "first") {
        store.closeCloneProject()
        cleanup()
      }
      await open()
      type(address(), "https://github.com/owner/repo.git")
      type(agentName(), name)
      fireEvent.click(clone())
    }
    await waitFor(() => expect(posted).toHaveLength(3))

    // The first dialog's clone started: that closes the first dialog, which is
    // already gone, and not the one on screen now.
    first.release(started("op-a"))
    // The second dialog's refusal is about the second dialog's answers.
    second.release(reply(400, "The destination folder /home/u/repo is not empty."))
    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(store.getSnapshot().cloneProject?.name).toBe("third")
    expect(screen.queryByRole("alert")).toBeNull()
    // Busy sending, it keeps its focus and says it is unavailable.
    expect(clone().getAttribute("aria-busy")).toBe("true")
    expect(clone().getAttribute("aria-disabled")).toBe("true")

    third.release(started("op-c"))
    await waitFor(() => expect(store.getSnapshot().cloneProject).toBeNull())
  })

  it("says a refusal in a notice, in the same words, when the person left the dialog", async () => {
    const refusal = held()
    projectReplies = [refusal.promise]
    await open()
    type(address(), "https://github.com/owner/repo.git")
    fireEvent.click(screen.getByRole("button", { name: "Clone" }))
    await waitFor(() => expect(posted).toHaveLength(1))
    store.closeCloneProject()
    refusal.release(reply(400, "The destination folder /home/u/repo is not empty."))
    await waitFor(() => expect(errors).toEqual(["The destination folder /home/u/repo is not empty."]))
  })

  it("fills the name from the pet-name box and sends the choice", async () => {
    await open()
    type(address(), "https://github.com/owner/repo.git")
    fireEvent.click(screen.getByRole("checkbox"))
    await waitFor(() => expect(agentName().value).toBe("quacky-mallard"))
    fireEvent.click(screen.getByRole("button", { name: "Clone" }))

    await waitFor(() => expect(store.getSnapshot().cloneProject).toBeNull())
    expect(posted).toMatchObject([{ agent_name: "quacky-mallard", random_name: true }])
  })

  it("shows only the pet name asked for last, never one an earlier dialog asked for", async () => {
    const earlier = held()
    const latest = held()
    nameReplies = [earlier.promise, latest.promise]
    await open()
    fireEvent.click(screen.getByRole("checkbox"))
    store.closeCloneProject()
    cleanup()
    await open()
    fireEvent.click(screen.getByRole("checkbox"))

    earlier.release(reply(200, JSON.stringify({ name: "stale-heron" })))
    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(agentName().value).toBe("")
    latest.release(reply(200, JSON.stringify({ name: "fresh-otter" })))
    await waitFor(() => expect(agentName().value).toBe("fresh-otter"))
  })

  it("keeps the dialog open and shows the refusal's sentence, whatever lands after it", async () => {
    projectReplies = [
      reply(400, "The destination folder /home/u/repo is not empty."),
    ]
    const startFolder = held()
    const petName = held()
    browseReplies = [startFolder.promise]
    nameReplies = [petName.promise]
    store.openCloneProject()
    render(<CloneProjectDialog />)
    type(address(), "https://github.com/owner/repo.git")
    type(destination(), "/home/u/repo")
    fireEvent.click(screen.getByRole("checkbox"))
    type(agentName(), "fixer")
    fireEvent.click(screen.getByRole("button", { name: "Clone" }))

    const alert = await screen.findByRole("alert")
    expect(alert.textContent).toBe("The destination folder /home/u/repo is not empty.")
    expect(alert.querySelector("svg")?.getAttribute("aria-hidden")).toBe("true")
    expect(store.getSnapshot().cloneProject).not.toBeNull()
    expect((screen.getByRole("button", { name: "Clone" }) as HTMLButtonElement).disabled).toBe(false)
    expect(store.getSnapshot().pendingCreateFocus).toBeNull()

    // The start folder and the pet name arriving now are nobody's answer to it.
    startFolder.release(reply(200, JSON.stringify({ path: "/home/u", entries: [] })))
    petName.release(reply(200, JSON.stringify({ name: "quacky-mallard" })))
    await waitFor(() => expect(store.getSnapshot().cloneProject?.startFolder).toBe("/home/u"))
    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(screen.getByRole("alert").textContent).toBe(
      "The destination folder /home/u/repo is not empty.",
    )

    // Answering the refusal retires it.
    type(destination(), "/home/u/elsewhere")
    expect(screen.queryByRole("alert")).toBeNull()
  })

  it("closes and shows dux's sentence once, as information, when dux took the clone without a record", async () => {
    projectReplies = [
      new Response(JSON.stringify({ message: "dux took the clone, but cannot say how it ends." }), {
        status: 202,
        headers: { "content-type": "application/json", "x-dux-accepted": "without-record" },
      }),
    ]
    await open()
    type(address(), "https://github.com/owner/repo.git")
    fireEvent.click(screen.getByRole("button", { name: "Clone" }))
    await waitFor(() => expect(store.getSnapshot().cloneProject).toBeNull())
    expect(infos).toEqual(["dux took the clone, but cannot say how it ends."])
    expect(errors).toEqual([])
  })

  it("shows dux's sentence once, as information, when dux took the clone without a record after the person left", async () => {
    const answer = held()
    projectReplies = [answer.promise]
    await open()
    type(address(), "https://github.com/owner/repo.git")
    fireEvent.click(screen.getByRole("button", { name: "Clone" }))
    await waitFor(() => expect(posted).toHaveLength(1))
    store.closeCloneProject()
    answer.release(
      new Response(JSON.stringify({ message: "dux took the clone, but cannot say how it ends." }), {
        status: 202,
        headers: { "content-type": "application/json", "x-dux-accepted": "without-record" },
      }),
    )
    await waitFor(() => expect(infos).toEqual(["dux took the clone, but cannot say how it ends."]))
    expect(errors).toEqual([])
  })

  it("shows once, in the dialog, a clone whose record had already failed when dux answered", async () => {
    projectReplies = [
      reply(
        202,
        JSON.stringify({
          id: "op-1",
          kind: "project.add",
          state: "failed",
          message: "The destination folder /home/u/repo is not empty.",
          created: [],
          removed: [],
          parts: [],
        }),
      ),
    ]
    await open()
    type(address(), "https://github.com/owner/repo.git")
    fireEvent.click(screen.getByRole("button", { name: "Clone" }))
    const alert = await screen.findByRole("alert")
    expect(alert.textContent).toBe("The destination folder /home/u/repo is not empty.")
    store.eventsSocket.onEvent({
      event: "status",
      key: "op-1",
      tone: "error",
      message: "The destination folder /home/u/repo is not empty.",
    })
    expect(statuses).toEqual([])
    expect(errors).toEqual([])
  })

  it("says in the app's own words a clone whose record failed with no sentence", async () => {
    projectReplies = [
      reply(
        202,
        JSON.stringify({ id: "op-1", kind: "project.add", state: "failed", message: "", created: [], removed: [], parts: [] }),
      ),
    ]
    await open()
    type(address(), "https://github.com/owner/repo.git")
    fireEvent.click(screen.getByRole("button", { name: "Clone" }))
    const alert = await screen.findByRole("alert")
    expect(alert.textContent).toBe(
      "The clone failed, and dux did not say why. Look at the destination folder before trying again.",
    )
  })

  // A long path wraps between its parts rather than inside one.
  it("keeps the names dux sent as chips in the refusal, with a path free to wrap after each slash", async () => {
    projectReplies = [
      duxAnswer(422, { "x-dux-reason": "refused" }, [
        "The destination folder ",
        chip("/home/u/projects/repo"),
        " is not empty.",
      ]),
    ]
    await open()
    type(address(), "https://github.com/owner/repo.git")
    fireEvent.click(screen.getByRole("button", { name: "Clone" }))
    const alert = await screen.findByRole("alert")
    expect(alert.textContent).toBe("The destination folder /home/u/projects/repo is not empty.")
    const code = alert.querySelector("code")
    expect(code?.innerHTML).toBe("/<wbr>home/<wbr>u/<wbr>projects/<wbr>repo")
    expect(errors).toEqual([])
  })

  it("labels each of its boxes, reads the agent name's rules with it, and marks a refused name", async () => {
    await open()
    expect(address().id).toBe((screen.getByText("Repository address") as HTMLLabelElement).htmlFor)
    expect(destination().id).toBe((screen.getByText("Destination folder") as HTMLLabelElement).htmlFor)
    const name = screen.getByRole("textbox", { name: "First agent's name (optional)" })
    const read = (name.getAttribute("aria-describedby") ?? "").split(" ").map((id) => document.getElementById(id)?.textContent)
    expect(read).toEqual(["Any name git accepts for a branch. This becomes the branch name."])
    type(name, "a..b")
    expect(name.getAttribute("aria-invalid")).toBe("true")
  })

  it("cannot be submitted without an address", async () => {
    await open()
    expect((screen.getByRole("button", { name: "Clone" }) as HTMLButtonElement).disabled).toBe(true)
  })
})

describe("CloneProjectDialog for a pull request", () => {
  const offer = {
    address: "https://github.com/acme/widget.git",
    host: "github.com",
    owner_repo: "acme/widget",
    number: 3,
    title: "Fix the thing",
    state: "OPEN",
    head_branch: "fix-thing",
    head_oid: "abc123",
    review_copy: { state: "not_needed" as const },
  }
  const needed = {
    state: "needed" as const,
    reason: "busy",
    branch: "fix-thing",
    copy_branch: "fix-thing-review",
    warning: ["Pushes would land on ", { name: "fix-thing-review", quoted: true }, "."],
  }
  const noFreeName = {
    state: "no_free_name" as const,
    reason: "busy",
    branch: "fix-thing",
    message: ["Every review name for ", { name: "fix-thing", quoted: true }, " is taken."],
  }

  async function openPr(
    extra: Partial<Parameters<typeof store.openCloneProject>[0] & object> = {},
    reviewCopy: unknown = offer.review_copy,
  ) {
    store.openCloneProject({
      reference: "acme/widget#3",
      repository: "github.com/acme/widget",
      incompleteSummary: null,
      hasProjects: false,
      name: "fix-thing",
      offer: { ...offer, review_copy: reviewCopy } as never,
      ...extra,
    })
    render(<CloneProjectDialog />)
    await waitFor(() => expect(checked).toHaveLength(1))
  }

  const primary = (name: string) => screen.getByRole("button", { name }) as HTMLButtonElement

  it("shows the pull request, the address and the folder, with no random-name box", async () => {
    await openPr()
    expect(screen.getByText("New agent from PR")).toBeTruthy()
    // A name is required here, so its label says it is the agent's name and not that it is optional.
    expect(screen.getByRole("textbox", { name: "Agent name" })).toBeTruthy()
    const chips = [...document.querySelectorAll("code")].map((c) => c.textContent)
    expect(chips).toEqual(["github.com/acme/widget", "#3", "Fix the thing", "fix-thing"])
    // The pull request's title and branch are part of the form, not what the
    // dialog is described as.
    const line = screen.getByText(/from branch/)
    expect(line.closest('[data-slot="modal-body"]')).not.toBeNull()
    expect(screen.getByRole("dialog").getAttribute("aria-describedby")).toBeTruthy()
    const description = document.getElementById(
      screen.getByRole("dialog").getAttribute("aria-describedby")!,
    )!
    expect(description.textContent).not.toContain("Fix the thing")
    expect((screen.getByLabelText("Repository address") as HTMLInputElement).value).toBe(
      "https://github.com/acme/widget.git",
    )
    expect(destination().value).toBe("/home/u/widget")
    expect(screen.queryByRole("checkbox")).toBeNull()
    expect(screen.queryByText("Choose an existing project")).toBeNull()
  })

  it("says which projects it could not check, and offers the existing projects", async () => {
    await openPr({ incompleteSummary: "1 has an address dux could not read", hasProjects: true })
    expect(document.body.textContent).toContain(
      "dux could not check every project (1 has an address dux could not read)",
    )
    const choose = screen.getByRole("button", { name: "Choose an existing project" })
    // It leads on within the dialog, so it is an outlined button, never a link. A
    // browser check cannot reach it: it shows only for a pull request link, which
    // dux looks up through `gh`, and the preview has none.
    expect(choose.className.split(" ")).not.toContain("underline")
    expect(choose.className.split(" ")).toContain("border-border")
  })

  it("posts the folder, the name and the pull request, with no address", async () => {
    await openPr()
    fireEvent.click(primary("Clone and create"))
    await waitFor(() => expect(store.getSnapshot().cloneProject).toBeNull())
    expect(checked).toEqual([
      {
        path: "/home/u/widget",
        host: "github.com",
        owner_repo: "acme/widget",
        number: 3,
        head_branch: "fix-thing",
        head_oid: "abc123",
      },
      expect.anything(),
    ])
    expect(posted).toEqual([
      {
        path: "/home/u/widget",
        agent_name: "fix-thing",
        pull_request: { host: "github.com", owner_repo: "acme/widget", number: 3 },
        add_existing: false,
      },
    ])
  })

  it("switches to the add when the folder turns out to be a checkout, and posts nothing until pressed again", async () => {
    await openPr()
    const checkout = () =>
      reply(200, JSON.stringify({ state: "checkout", path: "/home/u/widget" }))
    destinationReplies = [checkout(), checkout()]
    fireEvent.click(primary("Clone and create"))
    await screen.findByRole("button", { name: "Add this folder as a project" })
    expect(posted).toEqual([])
    expect(document.body.textContent).toContain("is already a checkout of")

    fireEvent.click(primary("Add this folder as a project"))
    await waitFor(() => expect(store.getSnapshot().cloneProject).toBeNull())
    expect(posted).toMatchObject([{ add_existing: true }])
  })

  it("shows a refused folder in the dialog and posts nothing", async () => {
    await openPr()
    destinationReplies = [reply(400, "/home/u/widget already holds something that isn't a checkout of github.com/acme/widget. Pick another folder.")]
    fireEvent.click(primary("Clone and create"))
    const alert = await screen.findByRole("alert")
    expect(alert.textContent).toContain("Pick another folder.")
    expect(alert.querySelector("svg")?.getAttribute("aria-hidden")).toBe("true")
    expect(posted).toEqual([])
    expect(primary("Clone and create").disabled).toBe(false)
  })

  it("cannot be submitted without a name", async () => {
    await openPr({ name: "" })
    expect(primary("Clone and create").disabled).toBe(true)
  })

  it("keeps the reference when choosing an existing project", async () => {
    await openPr({ hasProjects: true })
    fireEvent.click(screen.getByText("Choose an existing project"))
    expect(store.getSnapshot().cloneProject).toBeNull()
    expect(store.getSnapshot().pendingPrReference).toBe("acme/widget#3")
    expect(store.getSnapshot().newAgentPickerOpen).toBe(true)
  })

  describe("when the agent would need a review copy", () => {
    it("blocks the clone until the box is ticked, then posts the agreement it showed", async () => {
      await openPr({}, needed)
      expect(document.body.textContent).toContain('Pushes would land on')
      const box = screen.getByRole("checkbox", { name: "Create a review copy" })
      expect(box.getAttribute("aria-checked")).toBe("false")
      expect(primary("Clone and create").disabled).toBe(true)

      fireEvent.click(box)
      expect(primary("Clone and create").disabled).toBe(false)
      fireEvent.click(primary("Clone and create"))
      await waitFor(() => expect(store.getSnapshot().cloneProject).toBeNull())
      expect(posted).toMatchObject([
        { review_copy: true, review_copy_reason: "busy", review_copy_branch: "fix-thing-review" },
      ])
    })

    it("asks nothing once the name is not the pull request's branch", async () => {
      await openPr({}, needed)
      type(agentName(), "my-own-name")
      expect(screen.queryByRole("checkbox")).toBeNull()
      expect(primary("Clone and create").disabled).toBe(false)
      fireEvent.click(primary("Clone and create"))
      await waitFor(() => expect(store.getSnapshot().cloneProject).toBeNull())
      expect(posted[0]).not.toHaveProperty("review_copy")
    })

    it("takes back the tick and waits when the folder check answers differently", async () => {
      await openPr({}, needed)
      fireEvent.click(screen.getByRole("checkbox", { name: "Create a review copy" }))
      destinationReplies = [
        reply(200, JSON.stringify({ state: "checkout", path: "/home/u/widget", review_copy: { state: "not_needed" } })),
      ]
      fireEvent.click(primary("Clone and create"))
      await screen.findByRole("button", { name: "Add this folder as a project" })
      expect(posted).toEqual([])
      expect(screen.queryByRole("checkbox")).toBeNull()
    })

    it("blocks the clone for good while no review name is free and the name is the branch", async () => {
      await openPr({}, noFreeName)
      expect(document.body.textContent).toContain("Every review name for")
      expect(primary("Clone and create").disabled).toBe(true)
      type(agentName(), "my-own-name")
      expect(primary("Clone and create").disabled).toBe(false)
    })

    it("lets go of a folder's no-free-name answer when the folder changes", async () => {
      destinationReplies = [
        reply(
          200,
          JSON.stringify({ state: "checkout", path: "/home/u/widget", review_copy: noFreeName }),
        ),
      ]
      await openPr()
      await waitFor(() => expect(primary("Add this folder as a project").disabled).toBe(true))
      type(destination(), "/home/u/elsewhere")
      expect(primary("Add this folder as a project").disabled).toBe(false)
    })

    it("asks about a name spelled like a review copy, from the answer for that name", async () => {
      await openPr()
      destinationReplies = [
        reply(
          200,
          JSON.stringify({
            state: "free",
            path: "/home/u/widget",
            review_copy: {
              state: "needed",
              reason: "typed",
              branch: "fix-thing",
              copy_branch: "fix-thing-review",
              warning: ["The name ", { name: "fix-thing-review", quoted: true }, " is a copy."],
            },
          }),
        ),
      ]
      type(agentName(), "fix-thing-review")
      await screen.findByRole("checkbox", { name: "Create a review copy" })
      expect(checked[1]).toMatchObject({ agent_name: "fix-thing-review" })
      expect(primary("Clone and create").disabled).toBe(true)

      fireEvent.click(screen.getByRole("checkbox", { name: "Create a review copy" }))
      destinationReplies = [
        reply(
          200,
          JSON.stringify({
            state: "free",
            path: "/home/u/widget",
            review_copy: {
              state: "needed",
              reason: "typed",
              branch: "fix-thing",
              copy_branch: "fix-thing-review",
              warning: ["The name ", { name: "fix-thing-review", quoted: true }, " is a copy."],
            },
          }),
        ),
      ]
      fireEvent.click(primary("Clone and create"))
      await waitFor(() => expect(store.getSnapshot().cloneProject).toBeNull())
      expect(posted).toMatchObject([
        {
          agent_name: "fix-thing-review",
          review_copy: true,
          review_copy_reason: "typed",
          review_copy_branch: "fix-thing-review",
        },
      ])
    })
  })

  it("drops a press when the name is edited while the folder is being checked", async () => {
    await openPr()
    const check = held()
    destinationReplies = [check.promise]
    fireEvent.click(primary("Clone and create"))
    await waitFor(() => expect(checked).toHaveLength(2))
    type(agentName(), "other-name")
    expect(primary("Clone and create").disabled).toBe(false)
    check.release(reply(200, JSON.stringify({ state: "free", path: "/home/u/widget" })))
    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(posted).toEqual([])
    expect(store.getSnapshot().cloneProject?.submitting).toBe(false)
  })

  it("keeps the button disabled while the clone is being sent, whatever is edited", async () => {
    await openPr()
    const sent = held()
    projectReplies = [sent.promise]
    fireEvent.click(primary("Clone and create"))
    await waitFor(() => expect(posted).toHaveLength(1))
    type(destination(), "/home/u/elsewhere")
    expect(primary("Clone and create").getAttribute("aria-busy")).toBe("true")
    expect(primary("Clone and create").getAttribute("aria-disabled")).toBe("true")
    sent.release(started("op-1"))
    await waitFor(() => expect(store.getSnapshot().cloneProject).toBeNull())
    expect(posted).toHaveLength(1)
  })

  it("is not stranded by a start folder that arrives after the press", async () => {
    const start = held()
    browseReplies = [start.promise]
    store.openCloneProject({
      reference: "acme/widget#3",
      repository: "github.com/acme/widget",
      incompleteSummary: null,
      hasProjects: false,
      name: "fix-thing",
      offer: offer as never,
    })
    render(<CloneProjectDialog />)
    type(destination(), "/srv/mine")
    const check = held()
    destinationReplies = [check.promise]
    fireEvent.click(primary("Clone and create"))
    await waitFor(() => expect(checked).toHaveLength(1))
    start.release(reply(200, JSON.stringify({ path: "/home/u", entries: [] })))
    await waitFor(() => expect(store.getSnapshot().cloneProject?.startFolder).toBe("/home/u"))
    check.release(reply(200, JSON.stringify({ state: "free", path: "/srv/mine" })))
    await waitFor(() => expect(store.getSnapshot().cloneProject).toBeNull())
    expect(posted).toMatchObject([{ path: "/srv/mine" }])
    expect(checked).toHaveLength(1)
  })

  it("does not call an empty name an error before anything is typed", async () => {
    await openPr({ name: "" })
    expect(agentName().getAttribute("aria-invalid")).not.toBe("true")
    expect(primary("Clone and create").disabled).toBe(true)
  })
})
