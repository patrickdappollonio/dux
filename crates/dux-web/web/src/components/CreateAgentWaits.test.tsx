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
const errors: string[] = []
const successes: string[] = []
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
      actual.notifyWarning(...args)
    },
    notifyError: (...args: Parameters<typeof actual.notifyError>) => {
      errors.push(actual.noticeText(args[0]))
      actual.notifyError(...args)
    },
  }
})

const held: Array<(response: Response) => void> = []
// Fails the create as a fetch that never reached the server.
const unreached: Array<() => void> = []
const lookups: Array<(response: Response) => void> = []
const fetchMock = vi.fn((url: string, init?: RequestInit) => {
  if (String(url).includes("/api/v1/sessions") && init?.method === "POST") {
    return new Promise<Response>((resolve, reject) => {
      held.push(resolve)
      unreached.push(() => reject(new TypeError("Failed to fetch")))
    })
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
const taken = () => new Response(JSON.stringify({ op_id: "op-1" }), { status: 202 })
const REFUSAL = ["The branch ", chip("feat"), " is checked out elsewhere."]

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
  warnings.length = 0
  errors.length = 0
  successes.length = 0
  fetchMock.mockClear()
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1280 })
})
afterEach(() => {
  cleanup()
  act(() => store.closeCreateAgent())
})

// dux's web server holds a from-PR create open for up to a minute and answers
// that it took it even when the create failed, so the form does not wait.
describe("the New agent form's from-PR create", () => {
  const creates = () =>
    fetchMock.mock.calls.filter(([url, init]) => String(url).includes("/api/v1/sessions") && init?.method === "POST")

  it("closes once the create is sent", async () => {
    const button = await openFromPr()
    fireEvent.click(button())
    await waitFor(() => expect(creates()).toHaveLength(1))
    expect(store.getSnapshot().createAgentTarget).toBeNull()
    act(() => held[0](taken()))
    await new Promise((resolve) => setTimeout(resolve, 10))
    expect(errors).toEqual([])
    expect(warnings).toEqual([])
  })

  it.each([
    ["refused", 422, "refused"],
    ["in the way", 409, "in-the-way"],
    ["already being made", 409, "create-in-flight"],
    ["failed", 500, "failed"],
  ] as const)("says dux's sentence in a notice when %s", async (_, status, reason) => {
    const button = await openFromPr()
    fireEvent.click(button())
    await waitFor(() => expect(creates()).toHaveLength(1))
    act(() => held[0](duxAnswer(status, { "x-dux-reason": reason }, REFUSAL)))
    await waitFor(() => expect(errors).toEqual(["The branch feat is checked out elsewhere."]))
    expect(warnings).toEqual([])
  })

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
      expect(button().getAttribute("aria-busy")).toBeNull()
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

  it("closes once dux's answer after the app's wait is that it took the create, and says so once", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    try {
      publishConnectionTiming({ new_agent_request_timeout_seconds: 45 })
      const button = await open()
      fireEvent.click(button())
      await waitFor(() => expect(posts()).toHaveLength(1))
      await act(async () => vi.advanceTimersByTimeAsync(45_000))
      expect(form()).not.toBeNull()
      act(() => held[0](taken()))
      await waitFor(() => expect(store.getSnapshot().createAgentTarget).toBeNull())
      expect(successes).toEqual(["dux is creating the agent feat."])
    } finally {
      publishConnectionTiming(undefined)
      vi.useRealTimers()
    }
  })

  it("stays as the person left it, and says once that dux took the create, when they typed another name after the app's wait", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    try {
      publishConnectionTiming({ new_agent_request_timeout_seconds: 45 })
      const button = await open()
      fireEvent.click(button())
      await waitFor(() => expect(posts()).toHaveLength(1))
      await act(async () => vi.advanceTimersByTimeAsync(45_000))
      await waitFor(() => expect(button().getAttribute("aria-busy")).toBeNull())
      fireEvent.change(nameField(), { target: { value: "feat-two" } })
      act(() => held[0](taken()))
      await waitFor(() => expect(successes).toEqual(["dux is creating the agent feat."]))
      await new Promise((resolve) => setTimeout(resolve, 10))
      expect(form()).not.toBeNull()
      expect(nameField().value).toBe("feat-two")
      expect(successes).toEqual(["dux is creating the agent feat."])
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
