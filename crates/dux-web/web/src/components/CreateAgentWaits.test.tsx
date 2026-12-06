// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react"

import { chip } from "@/lib/prose"
import { installBrowserHistory } from "@/test/browserHistory"
import { duxAnswer } from "@/test/duxAnswer"

// The New agent form's fork and from-PR creates, on the real store, each held
// until the test answers it as dux would, and so is the lookup of the project
// a pull request is in.
installBrowserHistory()

const warnings: string[] = []
const errors: string[] = []
vi.mock("@/lib/notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/notify")>()
  return {
    ...actual,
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
const lookups: Array<(response: Response) => void> = []
const fetchMock = vi.fn((url: string, init?: RequestInit) => {
  if (String(url).includes("/api/v1/sessions") && init?.method === "POST") {
    return new Promise<Response>((resolve) => held.push(resolve))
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
  lookups.length = 0
  warnings.length = 0
  errors.length = 0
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

  it("says it is not known whether the agent was made, and to look in the list, when dux did not answer", async () => {
    const button = await open()
    fireEvent.click(button())
    await waitFor(() => expect(posts()).toHaveLength(1))
    act(() =>
      held[0](duxAnswer(503, { "x-dux-reason": "no-answer" }, ["dux stopped answering."])),
    )
    await waitFor(() =>
      expect(within(form()!).getByRole("alert").textContent).toBe(
        "It is not known whether the agent feat was created, because no answer from dux says so. Look in the list before trying again.",
      ),
    )
    expect(nameField().value).toBe("feat")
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
