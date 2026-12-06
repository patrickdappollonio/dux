// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react"

import { chip } from "@/lib/prose"
import { installBrowserHistory } from "@/test/browserHistory"
import { dropFocusUnheard, settleFirstFocus } from "@/test/confirmWaits"
import { duxAnswer } from "@/test/duxAnswer"

// The New agent form's fork and from-PR creates, on the real store, each held
// until the test answers it as dux would, and so is the lookup of the project
// a pull request is in.
installBrowserHistory()

const warnings: string[] = []
const warningIds: Array<string | undefined> = []
const errors: string[] = []
const errorIds: Array<string | undefined> = []
const successes: string[] = []
// dux's own statuses that reached the page's notices, and the notices taken away.
const statuses: string[] = []
const dismissed: string[] = []
// Error notices raised and notices taken away, in the order they happened.
const errorLog: string[] = []
vi.mock("@/lib/notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/notify")>()
  return {
    ...actual,
    notifySuccess: (...args: Parameters<typeof actual.notifySuccess>) => {
      successes.push(actual.noticeText(args[0]))
      actual.notifySuccess(...args)
    },
    notifyWarning: (...args: Parameters<typeof actual.notifyWarning>) => {
      warnings.push(actual.noticeText(args[0]))
      warningIds.push(args[1]?.id)
      actual.notifyWarning(...args)
    },
    notifyError: (...args: Parameters<typeof actual.notifyError>) => {
      errors.push(actual.noticeText(args[0]))
      errorIds.push(args[1]?.id)
      errorLog.push(`raised:${args[1]?.id}`)
      actual.notifyError(...args)
    },
    notifyStatus: (...args: Parameters<typeof actual.notifyStatus>) => {
      statuses.push(actual.noticeText(args[1]))
      actual.notifyStatus(...args)
    },
    dismissNotification: (id: string) => {
      dismissed.push(id)
      errorLog.push(`dismissed:${id}`)
      actual.dismissNotification(id)
    },
  }
})

const held: Array<(response: Response) => void> = []
// Fails the create as a fetch that never reached the server.
const unreached: Array<() => void> = []
const lookups: Array<(response: Response) => void> = []
// Each follow of a create's record, held until the test answers it.
const follows: Array<(response: Response) => void> = []
const fetchMock = vi.fn((url: string, init?: RequestInit) => {
  if (String(url).includes("/api/v1/sessions") && init?.method === "POST") {
    return new Promise<Response>((resolve, reject) => {
      held.push(resolve)
      unreached.push(() => reject(new TypeError("Failed to fetch")))
    })
  }
  if (String(url).includes("/api/v1/operations/")) {
    return new Promise<Response>((resolve) => follows.push(resolve))
  }
  if (String(url).includes("/api/v1/pull-requests/resolve")) {
    return new Promise<Response>((resolve) => lookups.push(resolve))
  }
  return Promise.reject(new Error("offline test"))
})
vi.stubGlobal("fetch", fetchMock)
vi.spyOn(console, "warn").mockImplementation(() => {})

const store = await import("@/lib/store")
const { CreateAgentDialog } = await import("./CreateAgentDialog")
const { publishConnectionTiming } = await import("@/lib/connectionTiming")

const form = () => screen.queryByRole("dialog", { name: /^(Fork|New agent)/, hidden: true })
const nameField = () => screen.getByRole("textbox", { name: /Branch name/ }) as HTMLInputElement
const posts = () => fetchMock.mock.calls.filter(([, init]) => init?.method === "POST")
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
const json = (body: unknown, status: number, headers: Record<string, string> = {}) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json", ...headers },
  })
const taken = (id = "op-1") =>
  json(record("running", { id }), 202, { location: `/api/v1/operations/${id}`, "x-dux-operation": id })
const REFUSAL = ["The branch ", chip("feat"), " is checked out elsewhere."]
// dux's own status for the create it took, sent to the browser that asked.
const duxCreated = () =>
  act(() =>
    store.eventsSocket.onEvent({
      event: "status",
      key: "op-1",
      tone: "success",
      message: "dux created the agent feat.",
    } as never),
  )

async function openFork() {
  render(<CreateAgentDialog />)
  act(() => store.openForkAgent("s1"))
  await waitFor(() => expect(form()).not.toBeNull())
  fireEvent.change(nameField(), { target: { value: "feat" } })
  return () => within(form()!).getByRole("button", { name: "Fork agent" })
}

async function openFromPr() {
  render(<CreateAgentDialog />)
  act(() => store.openCreateAgentFromPr("p1"))
  await waitFor(() => expect(form()).not.toBeNull())
  fireEvent.change(screen.getByRole("textbox", { name: "GitHub pull request" }), {
    target: { value: "o/r#1" },
  })
  fireEvent.change(nameField(), { target: { value: "feat" } })
  return () => within(form()!).getByRole("button", { name: "Create from PR" })
}

beforeEach(() => {
  held.length = 0
  unreached.length = 0
  lookups.length = 0
  follows.length = 0
  statuses.length = 0
  dismissed.length = 0
  errorLog.length = 0
  warnings.length = 0
  warningIds.length = 0
  errors.length = 0
  errorIds.length = 0
  successes.length = 0
  fetchMock.mockClear()
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1280 })
})
afterEach(() => {
  cleanup()
  act(() => store.closeCreateAgent())
})

describe("the New agent form's from-PR create", () => {
  const creates = () =>
    fetchMock.mock.calls.filter(([url, init]) => String(url).includes("/api/v1/sessions") && init?.method === "POST")

  it("loads until dux answers, and closes once dux took the create", async () => {
    const button = await openFromPr()
    fireEvent.click(button())
    await waitFor(() => expect(creates()).toHaveLength(1))
    await waitFor(() => expect(button().getAttribute("aria-busy")).toBe("true"))
    expect(form()).not.toBeNull()
    act(() => held[0](taken()))
    await waitFor(() => expect(store.getSnapshot().createAgentTarget).toBeNull())
    expect(errors).toEqual([])
    expect(warnings).toEqual([])
  })

  it.each([
    ["refuses it", 422, "refused"],
    ["finds something in the way", 409, "in-the-way"],
    ["is already making another", 409, "create-in-flight"],
    ["fails", 500, "failed"],
  ] as const)("stays open with dux's sentence when dux at once %s", async (_, status, reason) => {
    const button = await openFromPr()
    fireEvent.click(button())
    await waitFor(() => expect(creates()).toHaveLength(1))
    act(() => held[0](duxAnswer(status, { "x-dux-reason": reason }, REFUSAL)))
    const said = await waitFor(() => {
      const line = within(form()!).getByRole("alert")
      expect(line.textContent).toBe("The branch feat is checked out elsewhere.")
      return line
    })
    expect(said.querySelector("code")?.textContent).toBe("feat")
    expect(button().getAttribute("aria-busy")).toBeNull()
    expect(nameField().value).toBe("feat")
    expect(errors).toEqual([])
    expect(warnings).toEqual([])
  })

  it("waits in place too once the pull request's project is looked up, keeping dux's refusal", async () => {
    render(<CreateAgentDialog />)
    act(() => store.openCreateAgentFromPr(null))
    await waitFor(() => expect(form()).not.toBeNull())
    fireEvent.change(screen.getByRole("textbox", { name: "GitHub pull request" }), {
      target: { value: "o/r#1" },
    })
    fireEvent.click(within(form()!).getAllByRole("button").at(-1)!)
    await waitFor(() => expect(lookups).toHaveLength(1))
    act(() =>
      lookups[0](
        json(
          { repository: "o/r", number: 1, projects: [{ id: "p1", name: "web" }], uninspected_count: 0, uninspected_summary: null },
          200,
        ),
      ),
    )
    await waitFor(() => expect(creates()).toHaveLength(1))
    expect(form()).not.toBeNull()
    act(() => held[0](duxAnswer(422, { "x-dux-reason": "refused" }, REFUSAL)))
    await waitFor(() =>
      expect(within(form()!).getByRole("alert").textContent).toBe("The branch feat is checked out elsewhere."),
    )
    expect(errors).toEqual([])
  })

  // dux answers a from-PR create with the record of its pull-request lookup,
  // and tells the create's own end under the create's key, a different one.
  it("tells once, in dux's own status for the create, that the create dux took then failed", async () => {
    const button = await openFromPr()
    fireEvent.click(button())
    await waitFor(() => expect(creates()).toHaveLength(1))
    act(() => held[0](taken("op-lookup")))
    await waitFor(() => expect(store.getSnapshot().createAgentTarget).toBeNull())
    act(() =>
      store.eventsSocket.onEvent({
        event: "status",
        key: "op-create",
        tone: "error",
        message: "The pull request o/r#1 could not be looked up.",
        segments: ["The pull request ", { name: "o/r#1", quoted: false }, " could not be looked up."],
      } as never),
    )
    await new Promise((resolve) => setTimeout(resolve, 10))
    expect(statuses).toEqual(["The pull request o/r#1 could not be looked up."])
    expect(errors).toEqual([])
    expect(follows).toHaveLength(0)
  })

  // dux asks under the create's own key, by the request the create named.
  it("opens again on dux's question about a review copy, with no notice of the failure it ends", async () => {
    render(<CreateAgentDialog />)
    act(() => store.openCreateAgentFromPr("p1"))
    await waitFor(() => expect(form()).not.toBeNull())
    fireEvent.change(screen.getByRole("textbox", { name: "GitHub pull request" }), {
      target: { value: "o/r#1" },
    })
    fireEvent.change(nameField(), { target: { value: "feat" } })
    fireEvent.click(within(form()!).getByRole("button", { name: "Create from PR" }))
    await waitFor(() => expect(creates()).toHaveLength(1))
    const askId = JSON.parse(String(creates()[0][1]?.body)).ask_id as string
    act(() => held[0](taken("op-ask-lookup")))
    await waitFor(() => expect(store.getSnapshot().createAgentTarget).toBeNull())
    act(() =>
      store.eventsSocket.onEvent({
        event: "status",
        key: "op-ask-create",
        tone: "error",
        message: "The branch feat is checked out elsewhere.",
        ask: {
          kind: "review_copy",
          warned: "busy:feat-review",
          warning: ["The branch ", { name: "feat", quoted: false }, " is checked out elsewhere."],
          request: askId,
        },
      } as never),
    )
    await waitFor(() => expect(form()).not.toBeNull())
    expect(screen.getByRole("checkbox", { name: "Create a review copy" })).not.toBeNull()
    expect(nameField().value).toBe("feat")
    await new Promise((resolve) => setTimeout(resolve, 10))
    expect(statuses).toEqual([])
    expect(errors).toEqual([])
    expect(follows).toHaveLength(0)
  })

  // dux's question about a review copy, under the create's key, for the
  // request the create named.
  const question = (request: string) =>
    act(() =>
      store.eventsSocket.onEvent({
        event: "status",
        key: `op-ask-${request}`,
        tone: "error",
        message: "The branch feat is checked out elsewhere.",
        ask: {
          kind: "review_copy",
          warned: "busy:feat-review",
          warning: ["The branch ", { name: "feat", quoted: false }, " is checked out elsewhere."],
          request,
        },
      } as never),
    )

  // Sends the create, lets the app's wait pass, and returns the create's ask id.
  async function fromPrPastTheWait() {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    publishConnectionTiming({ new_agent_request_timeout_seconds: 45 })
    const button = await openFromPr()
    fireEvent.click(button())
    await waitFor(() => expect(creates()).toHaveLength(1))
    await act(async () => vi.advanceTimersByTimeAsync(45_000))
    await waitFor(() => expect(button().getAttribute("aria-busy")).toBeNull())
    return JSON.parse(String(creates()[0][1]?.body)).ask_id as string
  }

  it("raises no warning of the app's wait beside the dialog dux's question reopened", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    try {
      publishConnectionTiming({ new_agent_request_timeout_seconds: 45 })
      const button = await openFromPr()
      fireEvent.click(button())
      await waitFor(() => expect(creates()).toHaveLength(1))
      question(JSON.parse(String(creates()[0][1]?.body)).ask_id as string)
      await waitFor(() => expect(form()).not.toBeNull())
      await act(async () => vi.advanceTimersByTimeAsync(45_000))
      expect(warnings).toEqual([])
      expect(screen.getByRole("checkbox", { name: "Create a review copy" })).not.toBeNull()
    } finally {
      publishConnectionTiming(undefined)
      vi.useRealTimers()
    }
  })

  it("opens again on dux's question about a review copy that comes after dux took the create past the app's wait", async () => {
    try {
      const askId = await fromPrPastTheWait()
      act(() => held[0](taken("op-late-lookup")))
      await waitFor(() => expect(store.getSnapshot().createAgentTarget).toBeNull())
      question(askId)
      await waitFor(() => expect(form()).not.toBeNull())
      expect(screen.getByRole("checkbox", { name: "Create a review copy" })).not.toBeNull()
      expect(nameField().value).toBe("feat")
      await new Promise((resolve) => setTimeout(resolve, 10))
      expect(statuses).toEqual([])
      expect(errors).toEqual([])
      expect(successes).toEqual([])
      expect(dismissed).toContain(warningIds[0])
    } finally {
      publishConnectionTiming(undefined)
      vi.useRealTimers()
    }
  })

  it.each([
    ["changed", () => fireEvent.change(nameField(), { target: { value: "feat-two" } }), "feat-two"],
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
    "tells dux's question about a review copy as a notice over a form the person %s past the app's wait",
    async (_how, change, value) => {
      try {
        const askId = await fromPrPastTheWait()
        await change()
        act(() => held[0](taken("op-late-lookup")))
        await waitFor(() => expect(dismissed).toHaveLength(1))
        question(askId)
        await waitFor(() => expect(statuses).toEqual(["The branch feat is checked out elsewhere."]))
        expect(successes).toEqual([])
        expect(errors).toEqual([])
        expect(form()).not.toBeNull()
        expect(nameField().value).toBe(value)
        expect(screen.queryByRole("checkbox", { name: "Create a review copy" })).toBeNull()
      } finally {
        publishConnectionTiming(undefined)
        vi.useRealTimers()
      }
    },
  )

  it("leaves the review-copy form open on dux's late take when the person unticked the box past the app's wait", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    try {
      publishConnectionTiming({ new_agent_request_timeout_seconds: 45 })
      const button = await openFromPr()
      fireEvent.click(button())
      await waitFor(() => expect(creates()).toHaveLength(1))
      const askId = JSON.parse(String(creates()[0][1]?.body)).ask_id as string
      act(() => held[0](taken("op-lookup")))
      await waitFor(() => expect(store.getSnapshot().createAgentTarget).toBeNull())
      question(askId)
      const box = () => screen.getByRole("checkbox", { name: "Create a review copy" })
      await waitFor(() => expect(box()).not.toBeNull())
      fireEvent.click(box())
      fireEvent.click(button())
      await waitFor(() => expect(creates()).toHaveLength(2))
      await act(async () => vi.advanceTimersByTimeAsync(45_000))
      await waitFor(() => expect(button().getAttribute("aria-busy")).toBeNull())
      fireEvent.click(box())
      act(() => held[1](taken("op-2")))
      await waitFor(() => expect(dismissed).toContain(warningIds[0]))
      await act(async () => {})
      expect(form()).not.toBeNull()
      expect(box().getAttribute("aria-checked")).toBe("false")
      expect(successes).toEqual([])
    } finally {
      publishConnectionTiming(undefined)
      vi.useRealTimers()
    }
  })

  // A 202 whose record already failed: the create dux took ended on the
  // question about a review copy.
  const failedAnswer = () =>
    json(record("failed", { id: "op-failed-lookup", message: "The branch feat is checked out elsewhere." }), 202, {
      location: "/api/v1/operations/op-failed-lookup",
      "x-dux-operation": "op-failed-lookup",
    })

  // dux's late answer and its question, in the order given.
  async function answerAndAsk(askId: string, answerFirst: boolean) {
    if (answerFirst) {
      act(() => held[0](failedAnswer()))
      await waitFor(() => expect(errors).toHaveLength(1))
      question(askId)
    } else {
      question(askId)
      await new Promise((resolve) => setTimeout(resolve, 10))
      act(() => held[0](failedAnswer()))
    }
    await new Promise((resolve) => setTimeout(resolve, 10))
  }

  // No error notice is on screen: each was taken away after it was raised.
  const noErrorLeft = () =>
    errorIds.every((id) => id !== undefined && errorLog.filter((e) => e.endsWith(`:${id}`)).pop() === `dismissed:${id}`)

  it.each([
    ["dux's late answer", true],
    ["dux's question", false],
  ] as const)(
    "opens again on dux's question about a review copy, with no error notice beside it, when %s comes first past the app's wait",
    async (_first, answerFirst) => {
      try {
        const askId = await fromPrPastTheWait()
        await answerAndAsk(askId, answerFirst)
        await waitFor(() => expect(form()).not.toBeNull())
        expect(screen.getByRole("checkbox", { name: "Create a review copy" })).not.toBeNull()
        expect(nameField().value).toBe("feat")
        expect(noErrorLeft()).toBe(true)
        expect(dismissed).toContain(warningIds[0])
        expect(statuses).toEqual([])
        expect(successes).toEqual([])
      } finally {
        publishConnectionTiming(undefined)
        vi.useRealTimers()
      }
    },
  )

  it.each([
    ["dux's late answer", true],
    ["dux's question", false],
  ] as const)(
    "tells dux's question about a review copy as the one notice over a form the person changed, when %s comes first past the app's wait",
    async (_first, answerFirst) => {
      try {
        const askId = await fromPrPastTheWait()
        fireEvent.change(nameField(), { target: { value: "feat-two" } })
        await answerAndAsk(askId, answerFirst)
        expect(statuses).toEqual(["The branch feat is checked out elsewhere."])
        expect(successes).toEqual([])
        expect(noErrorLeft()).toBe(true)
        expect(dismissed).toContain(warningIds[0])
        expect(nameField().value).toBe("feat-two")
        expect(screen.queryByRole("checkbox", { name: "Create a review copy" })).toBeNull()
      } finally {
        publishConnectionTiming(undefined)
        vi.useRealTimers()
      }
    },
  )

  it("looks the project up once however often it is pressed or Enter is pressed meanwhile", async () => {
    render(<CreateAgentDialog />)
    act(() => store.openCreateAgentFromPr(null))
    await waitFor(() => expect(form()).not.toBeNull())
    const reference = screen.getByRole("textbox", { name: "GitHub pull request" })
    fireEvent.change(reference, { target: { value: "o/r#1" } })
    const button = () => within(form()!).getAllByRole("button").at(-1)!
    fireEvent.click(button())
    await waitFor(() => expect(lookups).toHaveLength(1))
    fireEvent.click(button())
    fireEvent.keyDown(reference, { key: "Enter" })
    fireEvent.keyDown(nameField(), { key: "Enter" })
    act(() => store.submitNameDialog(""))
    await new Promise((resolve) => setTimeout(resolve, 10))
    expect(lookups).toHaveLength(1)
  })
})

describe.each([["fork", openFork]] as const)("the New agent form's %s create", (_variant, open) => {
  it("loads until dux answers, keeps dux's refusal once and what was typed, and closes once dux took it", async () => {
    const button = await open()
    fireEvent.click(button())
    await waitFor(() => expect(button().getAttribute("aria-busy")).toBe("true"))
    fireEvent.click(button())
    fireEvent.keyDown(nameField(), { key: "Enter" })
    await new Promise((resolve) => setTimeout(resolve, 10))
    expect(posts()).toHaveLength(1)

    act(() => held[0](duxAnswer(422, { "x-dux-reason": "refused" }, REFUSAL)))
    const said = await waitFor(() => {
      const lines = within(form()!)
        .getAllByRole("alert")
        .filter((el) => el.textContent === "The branch feat is checked out elsewhere.")
      expect(lines).toHaveLength(1)
      return lines[0]
    })
    expect(said.querySelector("code")?.textContent).toBe("feat")
    expect(form()).not.toBeNull()
    expect(nameField().value).toBe("feat")
    expect(button().getAttribute("aria-busy")).toBeNull()
    expect(errors).toEqual([])

    fireEvent.click(button())
    await waitFor(() => expect(posts()).toHaveLength(2))
    act(() => held[1](taken()))
    await waitFor(() => expect(store.getSnapshot().createAgentTarget).toBeNull())
    expect(errors).toEqual([])
  })

  it("leaves the name and the pet-name box as they were while dux has the create, and keeps Cancel", async () => {
    const button = await open()
    const box = screen.getByRole("checkbox", { name: "Use randomized pet name" })
    const ticked = box.getAttribute("aria-checked")
    fireEvent.click(button())
    await waitFor(() => expect(button().getAttribute("aria-busy")).toBe("true"))
    fireEvent.click(box)
    expect(box.getAttribute("aria-checked")).toBe(ticked)
    expect(nameField().matches(":disabled")).toBe(true)
    expect(nameField().value).toBe("feat")
    expect(within(form()!).getByRole("button", { name: "Cancel" }).matches(":disabled")).toBe(false)
  })

  it("puts the caret back in the name when dux refuses a create sent with Enter in it", async () => {
    await open()
    await settleFirstFocus(nameField())
    const name = nameField()
    act(() => name.focus())
    window.addEventListener("keydown", () => dropFocusUnheard(name), { once: true })
    fireEvent.keyDown(name, { key: "Enter" })
    await waitFor(() => expect(name.matches(":disabled")).toBe(true))
    expect(document.activeElement).toBe(document.body)
    act(() => held[0](duxAnswer(422, { "x-dux-reason": "refused" }, REFUSAL)))
    await waitFor(() => expect(document.activeElement).toBe(name))
  })

  it("puts the caret back in the name once the app's wait for a create sent with Enter in it has passed", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    try {
      publishConnectionTiming({ new_agent_request_timeout_seconds: 45 })
      await open()
      await settleFirstFocus(nameField())
      const name = nameField()
      act(() => name.focus())
      window.addEventListener("keydown", () => dropFocusUnheard(name), { once: true })
      fireEvent.keyDown(name, { key: "Enter" })
      await waitFor(() => expect(name.matches(":disabled")).toBe(true))
      expect(document.activeElement).toBe(document.body)
      await act(async () => vi.advanceTimersByTimeAsync(45_000))
      await waitFor(() => expect(document.activeElement).toBe(name))
    } finally {
      publishConnectionTiming(undefined)
      vi.useRealTimers()
    }
  })

  it.each([
    ["in the way", 409, "in-the-way"],
    ["driven", 423, "driven"],
    ["failed", 500, "failed"],
  ] as const)("stays open with dux's sentence when %s", async (_, status, reason) => {
    const button = await open()
    fireEvent.click(button())
    await waitFor(() => expect(posts()).toHaveLength(1))
    act(() => held[0](duxAnswer(status, { "x-dux-reason": reason }, ["dux said no."])))
    await waitFor(() => expect(within(form()!).getByRole("alert").textContent).toBe("dux said no."))
    expect(nameField().value).toBe("feat")
  })

  // dux's own sentence when it gave one, with the advice to look in the list once.
  it.each([
    [
      "dux's engine did not answer",
      () => held[0](duxAnswer(503, { "x-dux-reason": "no-answer" }, ["The engine did not answer in time."])),
      "It is not known whether the agent feat was created. The engine did not answer in time. Look in the list before trying again.",
    ],
    [
      "dux took the create but started no work",
      () =>
        held[0](
          new Response("the create was accepted but started no work; nothing to wait for", { status: 500 }),
        ),
      "It is not known whether the agent feat was created. The create was accepted but started no work; nothing to wait for. Look in the list before trying again.",
    ],
    [
      "dux's sentence ends on a name and has no full stop",
      () =>
        held[0](duxAnswer(503, { "x-dux-reason": "no-answer" }, ["The engine did not answer about ", chip("feat")])),
      "It is not known whether the agent feat was created. The engine did not answer about feat. Look in the list before trying again.",
    ],
    [
      "no answer came",
      () => unreached[0](),
      "It is not known whether the agent feat was created, because no answer from dux says so. Look in the list before trying again.",
    ],
  ] as const)("says it is not known whether the agent was made, and to look in the list, when %s", async (_, answer, said) => {
    const button = await open()
    fireEvent.click(button())
    await waitFor(() => expect(posts()).toHaveLength(1))
    act(answer)
    await waitFor(() => expect(within(form()!).getByRole("alert").textContent).toBe(said))
    expect(nameField().value).toBe("feat")
  })

  it.each([
    ["made it", () => new Response(JSON.stringify({ id: "s9" }), { status: 201 }), "dux created the agent feat."],
    ["took it to run on", taken, "dux is creating the agent feat."],
    [
      "made it under a record that already ended well",
      () => json(record("succeeded", { created: ["s9"] }), 202, { "x-dux-operation": "op-1" }),
      "dux created the agent feat.",
    ],
  ] as const)("confirms in a notice that dux %s for a person who left the form", async (_, answer, said) => {
    const button = await open()
    fireEvent.click(button())
    await waitFor(() => expect(posts()).toHaveLength(1))
    act(() => store.closeCreateAgent())
    act(() => held[0](answer()))
    await waitFor(() => expect(successes).toEqual([said]))
  })

  it("is freed with the name kept and says so once the app's wait for a new agent has passed", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    try {
      publishConnectionTiming({ new_agent_request_timeout_seconds: 45 })
      const button = await open()
      fireEvent.click(button())
      await waitFor(() => expect(button().getAttribute("aria-busy")).toBe("true"))
      await act(async () => vi.advanceTimersByTimeAsync(45_000))
      await waitFor(() => expect(button().getAttribute("aria-busy")).toBeNull())
      expect(nameField().value).toBe("feat")
      expect(within(form()!).queryByRole("alert")).toBeNull()
      expect(warnings).toEqual([
        "The server has not answered the request to create the agent feat after 45 seconds. It may still appear in the list, so look there before creating it again.",
      ])
    } finally {
      publishConnectionTiming(undefined)
      vi.useRealTimers()
    }
  })

  // The request runs on past the app's wait, and dux's late answer still lands.
  async function pastTheWait() {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    publishConnectionTiming({ new_agent_request_timeout_seconds: 45 })
    const button = await open()
    fireEvent.click(button())
    await waitFor(() => expect(button().getAttribute("aria-busy")).toBe("true"))
    await act(async () => vi.advanceTimersByTimeAsync(45_000))
    await waitFor(() => expect(warnings).toHaveLength(1))
  }

  it("closes the form as it was sent, and takes its warning away for dux's own status, when dux's late answer is that it took the create", async () => {
    try {
      await pastTheWait()
      act(() => held[0](taken()))
      await waitFor(() => expect(store.getSnapshot().createAgentTarget).toBeNull())
      expect(dismissed).toHaveLength(1)
      duxCreated()
      await new Promise((resolve) => setTimeout(resolve, 10))
      expect(statuses).toEqual(["dux created the agent feat."])
      expect(successes).toEqual([])
      expect(warnings).toHaveLength(1)
    } finally {
      publishConnectionTiming(undefined)
      vi.useRealTimers()
    }
  })

  it("leaves a form the person changed after the wait as they left it on dux's late answer", async () => {
    try {
      await pastTheWait()
      fireEvent.change(nameField(), { target: { value: "feat-two" } })
      act(() => held[0](taken()))
      await waitFor(() => expect(dismissed).toHaveLength(1))
      duxCreated()
      await act(async () => {})
      expect(statuses).toEqual(["dux created the agent feat."])
      expect(successes).toEqual([])
      expect(form()).not.toBeNull()
      expect(nameField().value).toBe("feat-two")
    } finally {
      publishConnectionTiming(undefined)
      vi.useRealTimers()
    }
  })

  it("tells dux's late refusal once as a notice, and leaves the form as it is", async () => {
    try {
      await pastTheWait()
      act(() => held[0](duxAnswer(422, { "x-dux-reason": "refused" }, REFUSAL)))
      await waitFor(() => expect(errors).toEqual(["The branch feat is checked out elsewhere."]))
      expect(within(form()!).queryByRole("alert")).toBeNull()
      expect(nameField().value).toBe("feat")
    } finally {
      publishConnectionTiming(undefined)
      vi.useRealTimers()
    }
  })

  it("raises dux's refusal as a notice for a person who left the form", async () => {
    const button = await open()
    fireEvent.click(button())
    await waitFor(() => expect(posts()).toHaveLength(1))
    act(() => store.closeCreateAgent())
    act(() => held[0](duxAnswer(422, { "x-dux-reason": "refused" }, REFUSAL)))
    await waitFor(() => expect(errors).toEqual(["The branch feat is checked out elsewhere."]))
  })
})
