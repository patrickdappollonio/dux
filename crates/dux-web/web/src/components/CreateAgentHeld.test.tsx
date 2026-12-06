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
vi.mock("@/lib/notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/notify")>()
  return {
    ...actual,
    notifySuccess: (...args: Parameters<typeof actual.notifySuccess>) => {
      successes.push(actual.noticeText(args[0]))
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
  }
})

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
  new Response(JSON.stringify({ existing_branch: { name: "feature-old", location: "local" } }), {
    status: 409,
    headers: { "content-type": "application/json" },
  })
const refused = () =>
  new Response("The project is gone.", {
    status: 400,
    headers: { "content-type": "text/plain" },
  })
const gateway = () => new Response("<html>Bad Gateway</html>", { status: 502 })
const started = () =>
  new Response(JSON.stringify({ id: "op-1" }), {
    status: 202,
    headers: { "content-type": "application/json" },
  })

async function openForm() {
  render(<Both />)
  act(() => store.openCreateAgent("p1"))
  await waitFor(() => expect(form()).not.toBeNull())
  fireEvent.change(nameField(), { target: { value: "feature-old" } })
}

// The create's deadline is passed on a fake clock rather than sat out.
const DEADLINE_SECONDS = 45
const DEADLINE_MS = DEADLINE_SECONDS * 1000
const passDeadline = () => act(() => vi.advanceTimersByTime(DEADLINE_MS))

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
  passDeadline()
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
    act(() => vi.advanceTimersByTime(DEADLINE_MS - 1000))
    expect(createButton().getAttribute("aria-busy")).toBe("true")
    expect(warnings).toHaveLength(0)
    act(() => vi.advanceTimersByTime(1000))
    expect(createButton().getAttribute("aria-busy")).toBeNull()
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
    passDeadline()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(2))
    passDeadline()
    expect(warnings).toHaveLength(2)
    expect(warningIds[0]).toBeDefined()
    expect(warningIds[1]).toBe(warningIds[0])
  })

  it("keeps one warning per agent, so another agent's does not replace it", async () => {
    await openForm()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    passDeadline()
    fireEvent.change(nameField(), { target: { value: "feature-new" } })
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(2))
    passDeadline()
    expect(warnings).toHaveLength(2)
    expect(warningIds[1]).not.toBe(warningIds[0])
  })

  it("keeps one warning per create when no name was typed", async () => {
    await openForm()
    fireEvent.change(nameField(), { target: { value: "" } })
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    passDeadline()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(2))
    passDeadline()
    expect(warnings).toHaveLength(2)
    expect(warningIds[1]).not.toBe(warningIds[0])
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
      passDeadline()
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
    passDeadline()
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

  // The words before the form waited: dux's answer leaves it unknown whether the agent was made.
  it.each([
    [
      "a 500 failed whose record did not come back",
      () =>
        duxAnswer(500, { "x-dux-reason": "failed" }, [
          "the change was made, but its operation record did not come back with the reply",
        ]),
      "It is not known whether the agent feature-old was created. The server answered with an error (HTTP 500). The agent may still appear in the list, so look there before creating it again.",
    ],
    [
      "a 500 failed whose sentence names a path",
      () => duxAnswer(500, { "x-dux-reason": "failed" }, ["The disk under ", chip("~/code"), " is full."]),
      "It is not known whether the agent feature-old was created. The server answered with an error (HTTP 500). The agent may still appear in the list, so look there before creating it again.",
    ],
    [
      "a 503 at-capacity",
      () => duxAnswer(503, { "x-dux-reason": "at-capacity" }, ["dux is busy with other requests; try again in a moment."]),
      "It is not known whether the agent feature-old was created. The server answered with an error (HTTP 503). The agent may still appear in the list, so look there before creating it again.",
    ],
    [
      "a 503 no-answer",
      () => duxAnswer(503, { "x-dux-reason": "no-answer" }, ["The engine did not answer in time."]),
      "It is not known whether the agent feature-old was created. The server answered with an error (HTTP 503). The agent may still appear in the list, so look there before creating it again.",
    ],
    [
      "a plain 500 that starts with dux's name",
      () => new Response("dux could not start it", { status: 500, headers: { "content-type": "text/plain" } }),
      "The server answered the request to create the agent feature-old with an error (HTTP 500): Dux could not start it. Look in the list before creating it again.",
    ],
  ] as const)("says it is not known whether the agent was created on %s after the wait, as before the form waited", async (_answer, answer, said) => {
    await openForm()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    passDeadline()
    act(() => held[0](answer()))
    await waitFor(() => expect(warnings).toHaveLength(2))
    expect(warnings[1]).toBe(said)
    expect(warningIds[1]).toBe(warningIds[0])
    expect(errors).toEqual([])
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
    passDeadline()
    act(() => held[0](duxAnswer(status, { "x-dux-reason": reason }, ["The project is busy."])))
    await waitFor(() => expect(errors).toHaveLength(1))
    expect(errors[0]).toBe("The agent feature-old was not created. The project is busy.")
    expect(errorIds[0]).toBe(warningIds[0])
    expect(dismissed).toEqual([])
  })

  it("replaces its warning with a refusal that comes after the wait", async () => {
    await openForm()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    passDeadline()
    act(() => held[0](refused()))
    await waitFor(() => expect(errors).toHaveLength(1))
    expect(errors[0]).toMatch(/feature-old was not created/)
    expect(errorIds[0]).toBe(warningIds[0])
  })

  it.each([
    ["a refusal over an existing branch", conflict],
    ["the create starting", started],
  ] as const)("opens nothing and closes nothing on %s after the wait", async (_answer, answer) => {
    await openForm()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    passDeadline()
    expect(warnings).toHaveLength(1)
    act(() => held[0](answer()))
    await new Promise((resolve) => setTimeout(resolve, 20))
    expect(question()).toBeNull()
    expect(form()).not.toBeNull()
    expect(nameField().value).toBe("feature-old")
  })

  it("says a refusal over an existing branch that comes after the wait", async () => {
    await openForm()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    passDeadline()
    expect(warnings).toHaveLength(1)
    act(() => held[0](conflict()))
    await waitFor(() => expect(errors).toHaveLength(1))
    expect(errors[0]).toMatch(/feature-old was not created/)
    expect(errors[0]).toMatch(/already exists/)
    expect(errors[0]).toMatch(/offer to attach/)
    expect(question()).toBeNull()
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
    passDeadline()
    await waitFor(() => expect(attachButton().getAttribute("aria-busy")).toBeNull())
    expect(warnings).toEqual([
      "The server has not answered the request to create the agent feature-old after 45 seconds. It may still appear in the list, so look there before creating it again.",
    ])
  })

  it("closes with the form under it once dux's late answer is that it took the create, and says so once", async () => {
    await attach()
    passDeadline()
    await waitFor(() => expect(attachButton().getAttribute("aria-busy")).toBeNull())
    act(() => held[1](new Response(JSON.stringify({ op_id: "op-2" }), { status: 202 })))
    await waitFor(() => expect(question()).toBeNull())
    expect(store.getSnapshot().createAgentTarget).toBeNull()
    expect(successes).toEqual(["dux is creating the agent feature-old."])
  })

  it("leaves the form under it as the person left it, and says once that dux took the create, when they cancelled the prompt and typed another name after the app's wait", async () => {
    await attach()
    passDeadline()
    await waitFor(() => expect(attachButton().getAttribute("aria-busy")).toBeNull())
    fireEvent.click(within(question()!).getByRole("button", { name: "Cancel" }))
    await waitFor(() => expect(store.getSnapshot().existingBranchTarget).toBeNull())
    fireEvent.change(nameField(), { target: { value: "feature-new" } })
    act(() => held[1](new Response(JSON.stringify({ op_id: "op-2" }), { status: 202 })))
    await waitFor(() => expect(successes).toEqual(["dux is creating the agent feature-old."]))
    await act(async () => {})
    expect(store.getSnapshot().createAgentTarget).not.toBeNull()
    expect(nameField().value).toBe("feature-new")
    expect(successes).toEqual(["dux is creating the agent feature-old."])
  })

  it("says once that dux is creating the agent when the person left the prompt before dux took the create", async () => {
    await attach()
    fireEvent.click(within(question()!).getByRole("button", { name: "Cancel" }))
    await waitFor(() => expect(store.getSnapshot().existingBranchTarget).toBeNull())
    act(() => held[1](new Response(JSON.stringify({ op_id: "op-2" }), { status: 202 })))
    await waitFor(() => expect(successes).toEqual(["dux is creating the agent feature-old."]))
    await act(async () => {})
    expect(successes).toEqual(["dux is creating the agent feature-old."])
    expect(warnings).toEqual([])
    expect(errors).toEqual([])
  })
})
