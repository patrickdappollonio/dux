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
    notifyStatus: (...args: Parameters<typeof actual.notifyStatus>) => {
      statuses.push(actual.noticeText(args[1]))
      actual.notifyStatus(...args)
    },
  }
})
// dux's own statuses that reached the page's notices.
const statuses: string[] = []

// Each create is held until the test answers it, or fails it as a fetch that
// never reached the server; one the app gives up on is cancelled, as the
// browser's fetch is.
const held: Array<(response: Response) => void> = []
const unreached: Array<() => void> = []
// What a follow of a create's record reads; unset, it is never answered.
let followed: (() => Response) | null = null
const fetchMock = vi.fn((url: string, init?: RequestInit) => {
  if (String(url).includes("/api/v1/sessions") && init?.method === "POST") {
    return new Promise<Response>((resolve, reject) => {
      held.push(resolve)
      unreached.push(() => reject(new TypeError("Failed to fetch")))
      init?.signal?.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError")))
    })
  }
  if (String(url).includes("/api/v1/operations/")) {
    return followed === null ? new Promise<Response>(() => {}) : Promise.resolve(followed())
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
  followed = null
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

  // The app gave the create up at its wait, so no answer of it can come after.
  it.each([
    ["a refusal over an existing branch", conflict],
    ["the create starting", started],
  ] as const)("opens nothing, closes nothing and says nothing more on %s after the wait", async (_answer, answer) => {
    await openForm()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    await passDeadline()
    expect(warnings).toHaveLength(1)
    act(() => held[0](answer()))
    await new Promise((resolve) => setTimeout(resolve, 20))
    expect(question()).toBeNull()
    expect(form()).not.toBeNull()
    expect(nameField().value).toBe("feature-old")
    expect(warnings).toHaveLength(1)
    expect(errors).toEqual([])
  })

  // The form closed when dux took the create; dux's own status for the same
  // record does not say it again.
  it("closes once dux took the create, and tells once in dux's words that it then failed", async () => {
    followed = () =>
      new Response(
        JSON.stringify(
          record("failed", {
            message: "The disk under ~/code is full.",
            segments: ["The disk under ", chip("~/code"), " is full."],
          }),
        ),
        { status: 200, headers: { "content-type": "application/json" } },
      )
    await openForm()
    fireEvent.click(createButton())
    await waitFor(() => expect(posts()).toBe(1))
    act(() => held[0](started()))
    await waitFor(() => expect(store.getSnapshot().createAgentTarget).toBeNull())
    await waitFor(() => expect(errors).toEqual(["The disk under ~/code is full."]))
    expect(errorIds).toEqual(["op-1"])
    act(() =>
      store.eventsSocket.onEvent({
        event: "status",
        key: "op-1",
        tone: "error",
        message: "The disk under ~/code is full.",
      }),
    )
    expect(statuses).toEqual([])
    expect(errors).toHaveLength(1)
    expect(warnings).toEqual([])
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
