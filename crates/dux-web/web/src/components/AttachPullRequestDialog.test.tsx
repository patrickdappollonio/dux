// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"

import type { DuxState } from "@/lib/store"
import { installBootStubs } from "@/test/bootStubs"
import { walkConfirmAnswers, walkFocusBack, walkLateMade } from "@/test/confirmWaits"

// Override `useDux` (seeded spine + target/draft) and spy the store actions the
// dialog fires, while every other store export stays intact. The submit's HTTP
// contract (PUT with the typed text) is covered at the store level in
// `lib/restActionsStore.test.ts`; what is pinned here is the dialog's wiring:
// the count line, the submit/close paths, and the vanished-target guard.
let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    setAttachPullRequestDraft: vi.fn(),
    attachPullRequest: vi.fn(() => Promise.resolve({ kind: "went" })),
    closeAttachPullRequest: vi.fn(),
  }
})

installBootStubs()
const { AttachPullRequestDialog } = await import("./AttachPullRequestDialog")
const store = await import("@/lib/store")
const setAttachPullRequestDraft = vi.mocked(store.setAttachPullRequestDraft)
const attachPullRequest = vi.mocked(store.attachPullRequest)
const closeAttachPullRequest = vi.mocked(store.closeAttachPullRequest)

function seed(
  target: string | null,
  draft: string,
  sessions: unknown[],
) {
  mockState = {
    attachPullRequestTarget: target,
    attachPullRequestDraft: draft,
    spine: { sessions },
  } as unknown as DuxState
}

const bare = {
  id: "s1",
  title: "quacky-mallard",
  workspace: { kind: "managed", project_id: "p1", branch_name: "dux/s1", initial_branch: "dux/s1", branch_provenance: "created", source_branch: "main", worktree_path: "/wt/s1" },
}
const withAutoPr = {
  ...bare,
  pr: {
    number: 7,
    state: "open",
    title: "Fix the flap",
    url: "https://github.com/o/r/pull/7",
    overridden: false,
  },
}

beforeEach(() => {
  installBootStubs()
  setAttachPullRequestDraft.mockClear()
  attachPullRequest.mockClear()
  closeAttachPullRequest.mockClear()
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe("AttachPullRequestDialog", () => {
  it("renders the field with the exact placeholder and says the agent has none yet", () => {
    seed("s1", "", [bare])
    render(<AttachPullRequestDialog />)
    expect(screen.getByPlaceholderText("PR URL, #123, or 123")).toBeTruthy()
    expect(screen.getByText(/One from another repository/).textContent).toBe(
      "quacky-mallard has no pull requests yet. One from another repository works too.",
    )
  })

  it("names its one box by what it takes and reads the agent's count with it", () => {
    seed("s1", "", [bare])
    render(<AttachPullRequestDialog />)
    const box = screen.getByRole("textbox", { name: "Pull request URL or number" })
    const count = document.getElementById(box.getAttribute("aria-describedby")!)!
    expect(count.textContent).toBe("quacky-mallard has no pull requests yet. One from another repository works too.")
    expect(count.className).toContain("text-xs")
  })

  it("names the agent as a chip and counts the pull requests it has, since attaching adds", () => {
    seed("s1", "", [
      {
        ...withAutoPr,
        prs: [withAutoPr.pr, { ...withAutoPr.pr, number: 8 }, { ...withAutoPr.pr, number: 9 }],
      },
    ])
    render(<AttachPullRequestDialog />)
    expect(screen.getByText(/beside the ones found/).textContent).toBe(
      "Adds a GitHub pull request to quacky-mallard, beside the ones found on its branches. Autodetection keeps running.",
    )
    const count = screen.getByText(/One from another repository/)
    expect(count.textContent).toBe(
      "quacky-mallard has 3 pull requests now. One from another repository works too.",
    )
    expect(count.querySelector("code")?.textContent).toBe("quacky-mallard")
  })

  it("routes typing to the store draft", () => {
    seed("s1", "", [bare])
    render(<AttachPullRequestDialog />)
    fireEvent.change(screen.getByPlaceholderText("PR URL, #123, or 123"), {
      target: { value: "#123" },
    })
    expect(setAttachPullRequestDraft).toHaveBeenCalledWith("#123")
  })

  it("submits the trimmed reference on the Attach button and on Enter in the field", async () => {
    seed("s1", "  #123 ", [bare])
    const view = render(<AttachPullRequestDialog />)
    fireEvent.click(screen.getByText("Attach"))
    expect(attachPullRequest).toHaveBeenCalledWith("s1", "#123")
    await vi.waitFor(() => expect(closeAttachPullRequest).toHaveBeenCalledTimes(1))
    view.unmount()
    render(<AttachPullRequestDialog />)
    fireEvent.keyDown(screen.getByPlaceholderText("PR URL, #123, or 123"), {
      key: "Enter",
    })
    expect(attachPullRequest).toHaveBeenCalledTimes(2)
  })

  it("loads Attach until dux answers, keeps dux's refusal and the reference, and goes back once dux took it", async () => {
    seed("s1", "#123", [bare])
    render(<AttachPullRequestDialog />)
    await walkConfirmAnswers({
      confirm: "Attach",
      send: attachPullRequest,
      closed: closeAttachPullRequest,
      kept: () =>
        expect((screen.getByPlaceholderText("PR URL, #123, or 123") as HTMLInputElement).value).toBe("#123"),
    })
  })

  it("closes on dux's late answer that it attached the pull request when the person changed nothing after the app stopped waiting", async () => {
    seed("s1", "#123", [bare])
    render(<AttachPullRequestDialog />)
    await walkLateMade({ confirm: "Attach", send: attachPullRequest, closed: closeAttachPullRequest })
  })

  it("stays as the person left it on dux's late answer that it attached the pull request when they typed another reference", async () => {
    seed("s1", "#123", [bare])
    const { rerender } = render(<AttachPullRequestDialog />)
    await walkLateMade({
      confirm: "Attach",
      send: attachPullRequest,
      closed: closeAttachPullRequest,
      change: () => {
        seed("s1", "#456", [bare])
        rerender(<AttachPullRequestDialog />)
      },
    })
    expect((screen.getByPlaceholderText("PR URL, #123, or 123") as HTMLInputElement).value).toBe("#456")
  })

  it("sends one attach however often Enter is pressed while dux has not answered", () => {
    attachPullRequest.mockReturnValueOnce(new Promise(() => {}))
    seed("s1", "#123", [bare])
    render(<AttachPullRequestDialog />)
    const field = screen.getByPlaceholderText("PR URL, #123, or 123")
    fireEvent.keyDown(field, { key: "Enter" })
    fireEvent.keyDown(field, { key: "Enter" })
    expect(attachPullRequest).toHaveBeenCalledTimes(1)
  })

  it("makes the reference field unavailable while dux has the attach", async () => {
    attachPullRequest.mockReturnValueOnce(new Promise(() => {}))
    seed("s1", "#123", [bare])
    render(<AttachPullRequestDialog />)
    const field = screen.getByPlaceholderText("PR URL, #123, or 123")
    expect(field.matches(":disabled")).toBe(false)
    fireEvent.click(screen.getByText("Attach"))
    await vi.waitFor(() => expect(field.matches(":disabled")).toBe(true))
    expect(screen.getByRole("button", { name: "Cancel" }).matches(":disabled")).toBe(false)
  })

  it.each([
    ["dux refuses it", { kind: "refused", message: "dux refused it.", notice: "error" }],
    ["the app stops waiting", { kind: "unanswered", later: new Promise(() => {}) }],
  ] as const)("puts the caret back in the reference when %s", async (_when, answer) => {
    seed("s1", "#123", [bare])
    render(<AttachPullRequestDialog />)
    await walkFocusBack({
      field: () => screen.getByPlaceholderText("PR URL, #123, or 123"),
      send: attachPullRequest,
      answer,
    })
  })

  it("does not submit an empty draft (button disabled, Enter inert)", () => {
    seed("s1", "   ", [bare])
    render(<AttachPullRequestDialog />)
    expect(
      (screen.getByText("Attach") as HTMLButtonElement).disabled,
    ).toBe(true)
    fireEvent.keyDown(screen.getByPlaceholderText("PR URL, #123, or 123"), {
      key: "Enter",
    })
    expect(attachPullRequest).not.toHaveBeenCalled()
  })

  it("cancel closes without submitting", () => {
    seed("s1", "#123", [bare])
    render(<AttachPullRequestDialog />)
    fireEvent.click(screen.getByText("Cancel"))
    expect(closeAttachPullRequest).toHaveBeenCalled()
    expect(attachPullRequest).not.toHaveBeenCalled()
  })

  it("closes itself when the target agent vanishes from the ViewModel", () => {
    seed("s1", "", [])
    render(<AttachPullRequestDialog />)
    expect(screen.queryByText("Attach pull request")).toBeNull()
    expect(closeAttachPullRequest).toHaveBeenCalled()
  })

  it("for a standalone agent asks for a link or owner/repo#123 and renders chipped refusal", async () => {
    const standalone = {
      id: "sa1",
      title: "notes",
      workspace: {
        kind: "folder",
        folder_path: "/home/me/notes",
        folder_label: "~/notes",
        repo_status: "no_repo",
        quiet_reason: "This folder has no git repository.",
      },
    }
    attachPullRequest.mockResolvedValueOnce({
      kind: "refused",
      notice: "error",
      message: [
        "Agent ",
        { name: "notes", quoted: true },
        " is a standalone agent and has no repository of its own, so the pull request must be named by its link or as ",
        { name: "owner/repo#123", quoted: false },
        ".",
      ],
    })
    seed("sa1", "123", [standalone])
    render(<AttachPullRequestDialog />)
    expect(screen.getByPlaceholderText("PR URL or owner/repo#123")).toBeTruthy()
    expect(
      screen.getByRole("textbox", { name: "Pull request URL or repository and number" }),
    ).toBeTruthy()
    expect(screen.queryByText(/Autodetection keeps running/)).toBeNull()
    fireEvent.click(screen.getByText("Attach"))
    const alert = await screen.findByRole("alert")
    expect(alert.textContent).toContain("no repository of its own")
    const chips = Array.from(alert.querySelectorAll("code")).map((el) => el.textContent)
    expect(chips).toEqual(["notes", "owner/repo#123"])
  })
})
