// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react"

import { chip } from "@/lib/prose"
import { installBrowserHistory } from "@/test/browserHistory"
import { duxAnswer } from "@/test/duxAnswer"

// The New agent form while the server has not yet answered its create, on the
// real store and a history with the Navigation API.
installBrowserHistory()

// The Changes pane's own wait, set short to show the create does not follow it
// but its own setting, published below at something other than its default.
vi.mock("@/lib/connectionTiming", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/connectionTiming")>()),
  changesRequestTimeoutMs: () => 60,
}))

const warnings: string[] = []
const warningIds: Array<string | undefined> = []
const errors: string[] = []
const errorIds: Array<string | undefined> = []
const dismissed: string[] = []
const successes: string[] = []
const successIds: Array<string | undefined> = []
const infos: string[] = []
const infoIds: Array<string | undefined> = []
vi.mock("@/lib/notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/notify")>()
  return {
    ...actual,
    notifyInfo: (...args: Parameters<typeof actual.notifyInfo>) => {
      infos.push(actual.noticeText(args[0]))
      infoIds.push(args[1]?.id)
      actual.notifyInfo(...args)
    },
    notifySuccess: (...args: Parameters<typeof actual.notifySuccess>) => {
      successes.push(actual.noticeText(args[0]))
      successIds.push(args[1]?.id)
      actual.notifySuccess(...args)
    },
    dismissNotification: (id: string) => {
      dismissed.push(id)
      actual.dismissNotification(id)
    },
    notifyWarning: (...args: Parameters<typeof actual.notifyWarning>) => {
      warnings.push(actual.noticeText(args[0]))
      warningIds.push(args[1]?.id)
      actual.notifyWarning(...args)
    },
    notifyError: (...args: Parameters<typeof actual.notifyError>) => {
      errors.push(actual.noticeText(args[0]))
      errorIds.push(args[1]?.id)
      actual.notifyError(...args)
    },
    notifyStatus: (...args: Parameters<typeof actual.notifyStatus>) => {
      statuses.push(actual.noticeText(args[1]))
      actual.notifyStatus(...args)
    },
  }
})
// dux's own statuses that reached the page's notices.
const statuses: string[] = []

// Each create is held until the test answers it, or fails it as a fetch that
// never reached the server.
const held: Array<(response: Response) => void> = []
const unreached: Array<() => void> = []
const fetchMock = vi.fn((url: string, init?: RequestInit) => {
  if (String(url).includes("/api/v1/sessions") && init?.method === "POST") {
    return new Promise<Response>((resolve, reject) => {
      held.push(resolve)
      unreached.push(() => reject(new TypeError("Failed to fetch")))
    })
  }
  return Promise.reject(new Error("offline test"))
})
vi.stubGlobal("fetch", fetchMock)
vi.spyOn(console, "warn").mockImplementation(() => {})

const store = await import("@/lib/store")
const { CreateAgentDialog } = await import("./CreateAgentDialog")
const { ConfirmUseExistingBranchDialog } = await import("./ConfirmUseExistingBranchDialog")
const { publishConnectionTiming } = await import("@/lib/connectionTiming")

function Both() {
  return (
    <>
      <CreateAgentDialog />
      <ConfirmUseExistingBranchDialog />
    </>
  )
}

const form = () => screen.queryByRole("dialog", { name: /^New agent/, hidden: true })
const question = () => screen.queryByRole("dialog", { name: /Attach to existing branch/ })
const nameField = () => screen.getByPlaceholderText("Branch name (optional)") as HTMLInputElement
const createButton = () => within(form()!).getByRole("button", { name: /Create agent/ })
const conflict = () =>
  new Response(
    JSON.stringify({
      error: "existing-branch",
      message:
        "A branch named feature-old already exists (local), so dux did not create the agent. Create it on that branch, or choose another name.",
      existing_branch: { name: "feature-old", location: "local" },
    }),
    {
      status: 409,
      headers: { "content-type": "application/json", "x-dux-reason": "existing-branch" },
    },
  )
const refused = () =>
  new Response("The project is gone.", {
    status: 400,
    headers: { "content-type": "text/plain" },
  })
const gateway = () => new Response("<html>Bad Gateway</html>", { status: 502 })
// The record of a create dux took.
const record = (state: string, extra: Record<string, unknown> = {}) => ({
  id: "op-1",
  kind: "agent.create",
  state,
  message: "",
  created: [],
  removed: [],
  parts: [],
  ...extra,
})
const started = () =>
  new Response(JSON.stringify(record("running")), {
    status: 202,
    headers: {
      "content-type": "application/json",
      location: "/api/v1/operations/op-1",
      "x-dux-operation": "op-1",
    },
  })

// dux's own status for the create it took, sent to the browser that asked.
const duxCreated = () =>
  act(() =>
    store.eventsSocket.onEvent({
      event: "status",
      key: "op-1",
      tone: "success",
      message: "dux created the agent feature-old.",
    } as never),
  )

async function openForm() {
  render(<Both />)
  act(() => store.openCreateAgent("p1"))
  await waitFor(() => expect(form()).not.toBeNull())
  fireEvent.change(nameField(), { target: { value: "feature-old" } })
}

// The create's deadline is passed on a fake clock rather than sat out.
const DEADLINE_SECONDS = 45
const DEADLINE_MS = DEADLINE_SECONDS * 1000
const passDeadline = () => act(async () => vi.advanceTimersByTimeAsync(DEADLINE_MS))

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true })
  publishConnectionTiming({ new_agent_request_timeout_seconds: DEADLINE_SECONDS })
  held.length = 0
  unreached.length = 0
  warnings.length = 0
  warningIds.length = 0
  errors.length = 0
  errorIds.length = 0
  dismissed.length = 0
  successes.length = 0
  successIds.length = 0
  infos.length = 0
  infoIds.length = 0
  statuses.length = 0
  fetchMock.mockClear()
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1280 })
})
afterEach(async () => {
  cleanup()
  act(() => {
    store.closeExistingBranch()
    store.closeCreateAgent()
  })
  // A create left unanswered says so at its deadline, which must not land in
  // the next test.
  await passDeadline()
  vi.useRealTimers()
})

const posts = () => fetchMock.mock.calls.filter(([, init]) => init?.method === "POST").length

describe("the New agent form with its create unanswered", () => {
  it("sends one create however often Enter is pressed in the name field", async () => {
    await openForm()
    for (let i = 0; i < 3; i++) fireEvent.keyDown(nameField(), { key: "Enter" })
    await new Promise((resolve) => setTimeout(resolve, 10))
    expect(posts()).toBe(1)
  })

  it("sends one create however often the store is asked", async () => {
    await openForm()
    act(() => {
      store.submitNameDialog("feature-old")
      store.submitNameDialog("feature-old")
    })
    await new Promise((resolve) => setTimeout(resolve, 10))
    expect(posts()).toBe(1)
  })

  it("is freed with the name kept and says so once its configured wait has passed", async () => {
    await openForm()
    fireEvent.click(createButton())
    await waitFor(() => expect(createButton().getAttribute("aria-busy")).toBe("true"))
    await act(async () => vi.advanceTimersByTimeAsync(DEADLINE_MS - 1000))
    expect(createButton().getAttribute("aria-busy")).toBe("true")
    expect(warnings).toHaveLength(0)
    await act(async () => vi.advanceTimersByTimeAsync(1000))
    await waitFor(() => expect(createButton().getAttribute("aria-busy")).toBeNull())
    expect(nameField().value).toBe("feature-old")
    expect(warnings).toHaveLength(1)
    expect(warnings[0]).toMatch(/has not answered/)
    expect(warnings[0]).toMatch(/after 45 seconds/)
    expect(warnings[0]).toMatch(/may still appear/)
  })

  it("replaces its warning when a second create also goes unanswered", async () => {
    await openForm()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    await passDeadline()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(2))
    await passDeadline()
    expect(warnings).toHaveLength(2)
    expect(warningIds[0]).toBeDefined()
    expect(warningIds[1]).toBe(warningIds[0])
  })

  it("keeps one warning per agent, so another agent's does not replace it", async () => {
    await openForm()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    await passDeadline()
    fireEvent.change(nameField(), { target: { value: "feature-new" } })
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(2))
    await passDeadline()
    expect(warnings).toHaveLength(2)
    expect(warningIds[1]).not.toBe(warningIds[0])
  })

  it("keeps one warning per create when no name was typed", async () => {
    await openForm()
    fireEvent.change(nameField(), { target: { value: "" } })
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    await passDeadline()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(2))
    await passDeadline()
    expect(warnings).toHaveLength(2)
    expect(warningIds[1]).not.toBe(warningIds[0])
  })

  // Before the wait has passed, the form closes and the answer is raised as a notice.
  it.each([
    ["a fetch that never reached the server", (i: number) => act(() => unreached[i]()), "Could not reach the server."],
    [
      "a plain error",
      (i: number) =>
        act(() =>
          held[i](
            new Response("the create was accepted but started no work; nothing to wait for", { status: 500 }),
          ),
        ),
      "the create was accepted but started no work; nothing to wait for",
    ],
    [
      "a project dux no longer knows",
      (i: number) =>
        act(() =>
          held[i](
            duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "project" }, ["That project is not there."]),
          ),
        ),
      "That project is not there.",
    ],
    [
      "something in the way",
      (i: number) => act(() => held[i](duxAnswer(409, { "x-dux-reason": "in-the-way" }, ["The project is busy."]))),
      "The project is busy.",
    ],
  ] as const)("closes and raises %s as an error, as before the form waited", async (_answer, answer, said) => {
    await openForm()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    answer(0)
    await waitFor(() => expect(errors).toEqual([said]))
    expect(warnings).toEqual([])
    expect(store.getSnapshot().createAgentTarget).toBeNull()
  })

  it.each([
    [
      "a gateway error",
      (i: number) => act(() => held[i](gateway())),
      "It is not known whether the agent feature-old was created. The server answered with an error (HTTP 502). The agent may still appear in the list, so look there before creating it again.",
    ],
    [
      "a fetch that never reached the server",
      (i: number) => act(() => unreached[i]()),
      "It is not known whether the agent feature-old was created. The server could not be reached. The agent may still appear in the list, so look there before creating it again.",
    ],
  ] as const)(
    "says the outcome is not known on %s after the wait, in place of its warning",
    async (_answer, answer, said) => {
      await openForm()
      fireEvent.click(createButton())
      await waitFor(() => expect(posts()).toBe(1))
      await passDeadline()
      answer(0)
      await waitFor(() => expect(warnings).toHaveLength(2))
      expect(errors).toHaveLength(0)
      expect(warnings[1]).toBe(said)
      expect(warningIds[1]).toBe(warningIds[0])
    },
  )

  it("names the server's own reason for an error that comes after the wait", async () => {
    await openForm()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    await passDeadline()
    act(() =>
      held[0](
        new Response("the change was made, but its operation record did not come back with the reply", {
          status: 500,
          headers: { "content-type": "text/plain" },
        }),
      ),
    )
    await waitFor(() => expect(warnings).toHaveLength(2))
    expect(warnings[1]).toBe(
      "The server answered the request to create the agent feature-old with an error (HTTP 500): The change was made, but its operation record did not come back with the reply. Look in the list before creating it again.",
    )
    expect(errors).toHaveLength(0)
  })

  // An answer is shown by the form's request, never left to the status stream.
  it.each([
    [409, "in-the-way"],
    [409, "create-in-flight"],
    [422, "refused"],
  ] as const)("replaces its warning with dux's sentence on a %i %s that comes after the wait", async (status, reason) => {
    await openForm()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    await passDeadline()
    act(() => held[0](duxAnswer(status, { "x-dux-reason": reason }, ["The project is busy."])))
    await waitFor(() => expect(errors).toHaveLength(1))
    expect(errors[0]).toBe("The agent feature-old was not created. The project is busy.")
    expect(errorIds[0]).toBe(warningIds[0])
    expect(dismissed).toEqual([])
  })

  it("says a refusal over an existing branch that comes after the wait, in place of its warning, and opens nothing", async () => {
    await openForm()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    await passDeadline()
    expect(warnings).toHaveLength(1)
    act(() => held[0](conflict()))
    await waitFor(() => expect(errors).toHaveLength(1))
    expect(errors[0]).toMatch(/feature-old was not created/)
    expect(errors[0]).toMatch(/already exists/)
    expect(errors[0]).toMatch(/offer to attach/)
    expect(errorIds[0]).toBe(warningIds[0])
    expect(question()).toBeNull()
    expect(form()).not.toBeNull()
    expect(nameField().value).toBe("feature-old")
  })

  it("closes the form as it was sent, takes its warning away and leaves the rest to dux's own status, when dux takes it after the wait", async () => {
    await openForm()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    await passDeadline()
    act(() => held[0](started()))
    await waitFor(() => expect(store.getSnapshot().createAgentTarget).toBeNull())
    expect(dismissed).toEqual([warningIds[0]])
    duxCreated()
    await new Promise((resolve) => setTimeout(resolve, 10))
    expect(statuses).toEqual(["dux created the agent feature-old."])
    expect(successes).toEqual([])
    expect(warnings).toHaveLength(1)
    expect(errors).toEqual([])
  })

  it.each([
    [
      "changed",
      () => fireEvent.change(nameField(), { target: { value: "feature-new" } }),
      "feature-new",
    ],
    [
      "closed and opened again",
      async () => {
        act(() => store.closeCreateAgent())
        act(() => store.openCreateAgent("p1"))
        await waitFor(() => expect(form()).not.toBeNull())
      },
      "",
    ],
  ] as const)(
    "leaves a form the person %s after the wait as they left it, and takes its warning away for dux's own status, when dux takes it late",
    async (_how, change, value) => {
      await openForm()
      fireEvent.click(createButton())
      await waitFor(() => expect(posts()).toBe(1))
      await passDeadline()
      await change()
      act(() => held[0](started()))
      await waitFor(() => expect(dismissed).toEqual([warningIds[0]]))
      duxCreated()
      await act(async () => {})
      expect(form()).not.toBeNull()
      expect(nameField().value).toBe(value)
      expect(statuses).toEqual(["dux created the agent feature-old."])
      expect(successes).toEqual([])
    },
  )

  it("shows dux's sentence in place of its warning, and keeps it, when dux takes it after the wait without a record", async () => {
    await openForm()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    await passDeadline()
    act(() =>
      held[0](
        new Response(JSON.stringify({ message: "dux took the create, but cannot say how it ends." }), {
          status: 202,
          headers: { "content-type": "application/json", "x-dux-accepted": "without-record" },
        }),
      ),
    )
    await waitFor(() => expect(infos).toEqual(["dux took the create, but cannot say how it ends."]))
    await act(async () => {})
    expect(infoIds[0]).toBe(warningIds[0])
    expect(dismissed).toEqual([])
    expect(successes).toEqual([])
    expect(errors).toEqual([])
  })

  it("tells once, in place of its warning, a create whose record had already failed when dux answered after the wait", async () => {
    await openForm()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    await passDeadline()
    act(() =>
      held[0](
        new Response(JSON.stringify(record("failed", { id: "op-failed", message: "The disk is full." })), {
          status: 202,
          headers: {
            "content-type": "application/json",
            location: "/api/v1/operations/op-failed",
            "x-dux-operation": "op-failed",
          },
        }),
      ),
    )
    await waitFor(() => expect(errors).toHaveLength(1))
    expect(errors[0]).toMatch(/The disk is full\./)
    expect(errorIds[0]).toBe(warningIds[0])
    act(() =>
      store.eventsSocket.onEvent({
        event: "status",
        key: "op-failed",
        tone: "error",
        message: "The disk is full.",
      } as never),
    )
    await new Promise((resolve) => setTimeout(resolve, 10))
    expect(statuses).toEqual([])
    expect(errors).toHaveLength(1)
  })

  // The form closed when dux took the create; dux's own status tells that it
  // then failed, and the app says nothing of its own.
  it("closes once dux took the create, and leaves its later failure to dux's own status", async () => {
    await openForm()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    act(() => held[0](started()))
    await waitFor(() => expect(store.getSnapshot().createAgentTarget).toBeNull())
    act(() =>
      store.eventsSocket.onEvent({
        event: "status",
        key: "op-1",
        tone: "error",
        message: "The disk under ~/code is full.",
        segments: ["The disk under ", chip("~/code"), " is full."],
      } as never),
    )
    await new Promise((resolve) => setTimeout(resolve, 10))
    expect(statuses).toEqual(["The disk under ~/code is full."])
    expect(errors).toEqual([])
    expect(warnings).toEqual([])
    expect(fetchMock.mock.calls.filter(([url]) => String(url).includes("/api/v1/operations/"))).toEqual([])
  })

  it.each([
    ["over an existing branch", conflict, /already exists/],
    ["for another reason", refused, /The project is gone/],
  ] as const)(
    "says a refusal %s of a create the form has stopped waiting for",
    async (_why, answer, reason) => {
      await openForm()
      fireEvent.click(createButton())
      await waitFor(() => expect(posts()).toBe(1))
      act(() => store.closeCreateAgent())
      act(() => store.openCreateAgent("p1"))
      await waitFor(() => expect(form()).not.toBeNull())
      fireEvent.change(nameField(), { target: { value: "feature-new" } })
      fireEvent.click(createButton())
      await waitFor(() => expect(posts()).toBe(2))
      act(() => held[0](answer()))
      await waitFor(() => expect(errors).toHaveLength(1))
      expect(errors[0]).toMatch(/feature-old was not created/)
      expect(errors[0]).toMatch(reason)
      expect(question()).toBeNull()
      expect(nameField().value).toBe("feature-new")
      expect(createButton().getAttribute("aria-busy")).toBe("true")
    },
  )
})

describe("the attach to existing branch prompt with its create unanswered", () => {
  const attachButton = () => within(question()!).getByRole("button", { name: "Attach to branch" })

  async function attach() {
    await openForm()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    act(() => held[0](conflict()))
    await waitFor(() => expect(question()).not.toBeNull())
    fireEvent.click(attachButton())
    await waitFor(() => expect(posts()).toBe(2))
    expect(attachButton().getAttribute("aria-busy")).toBe("true")
  }

  it("is freed once the app's wait has passed, saying dux has not answered and to look in the list", async () => {
    await attach()
    await passDeadline()
    await waitFor(() => expect(attachButton().getAttribute("aria-busy")).toBeNull())
    expect(warnings).toEqual([
      "The server has not answered the request to create the agent feature-old after 45 seconds. It may still appear in the list, so look there before creating it again.",
    ])
  })

  it("closes with the form under it once dux's late answer is that it took the create, and takes its warning away for dux's own status", async () => {
    await attach()
    await passDeadline()
    await waitFor(() => expect(attachButton().getAttribute("aria-busy")).toBeNull())
    act(() => held[1](started()))
    await waitFor(() => expect(question()).toBeNull())
    expect(store.getSnapshot().createAgentTarget).toBeNull()
    expect(dismissed).toEqual([warningIds[0]])
    duxCreated()
    await new Promise((resolve) => setTimeout(resolve, 10))
    expect(statuses).toEqual(["dux created the agent feature-old."])
    expect(successes).toEqual([])
  })

  it("leaves the form under it as the person left it, and takes its warning away for dux's own status, when they cancelled the prompt and typed another name after the app's wait", async () => {
    await attach()
    await passDeadline()
    await waitFor(() => expect(attachButton().getAttribute("aria-busy")).toBeNull())
    fireEvent.click(within(question()!).getByRole("button", { name: "Cancel" }))
    await waitFor(() => expect(store.getSnapshot().existingBranchTarget).toBeNull())
    fireEvent.change(nameField(), { target: { value: "feature-new" } })
    act(() => held[1](started()))
    await waitFor(() => expect(dismissed).toEqual([warningIds[0]]))
    duxCreated()
    await act(async () => {})
    expect(store.getSnapshot().createAgentTarget).not.toBeNull()
    expect(nameField().value).toBe("feature-new")
    expect(statuses).toEqual(["dux created the agent feature-old."])
    expect(successes).toEqual([])
  })

  it("says once that dux is creating the agent when the person left the prompt before dux took the create", async () => {
    await attach()
    fireEvent.click(within(question()!).getByRole("button", { name: "Cancel" }))
    await waitFor(() => expect(store.getSnapshot().existingBranchTarget).toBeNull())
    act(() => held[1](started()))
    await waitFor(() => expect(successes).toEqual(["dux is creating the agent feature-old."]))
    await act(async () => {})
    expect(successes).toEqual(["dux is creating the agent feature-old."])
    expect(warnings).toEqual([])
    expect(errors).toEqual([])
  })
})
