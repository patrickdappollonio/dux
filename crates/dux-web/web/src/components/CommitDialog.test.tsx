// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react"
import { chip, type Prose } from "@/lib/prose"
import { installBootStubsAndMatchMedia } from "@/test/bootStubs"
import { duxAnswer } from "@/test/duxAnswer"
import { stubRoutedFetch } from "@/test/routedFetch"

// The commit dialog closes on its commit's answer only while it is still the
// dialog the commit was sent from, with the box unchanged.

let resolveCommit: (() => void) | null = null
const commit = vi.hoisted(() =>
  vi.fn(
    () =>
      new Promise<void>((resolve) => {
        resolveCommit = resolve
      }),
  ),
)
vi.mock("@/lib/git", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/git")>()
  return { ...actual, git: { ...actual.git, commit } }
})

const notifySuccess = vi.hoisted(() => vi.fn())
const notifyWarning = vi.hoisted(() => vi.fn())
const notifyError = vi.hoisted(() => vi.fn())
vi.mock("@/lib/notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/notify")>()
  return { ...actual, notifySuccess, notifyWarning, notifyError }
})

installBootStubsAndMatchMedia()
const realGit = await vi.importActual<typeof import("@/lib/git")>("@/lib/git")
const { CommitDialog } = await import("./CommitDialog")
const { getSnapshot, openCommit, setCommitDraft } = await import("@/lib/store")

afterEach(() => {
  cleanup()
  vi.clearAllMocks()
})

describe("CommitDialog: the commit's answer", () => {
  it("closes the dialog it was sent from when nothing changed", async () => {
    act(() => openCommit("agent-a"))
    render(<CommitDialog />)
    fireEvent.change(screen.getByPlaceholderText("Commit message…"), {
      target: { value: "commit for A" },
    })
    fireEvent.click(screen.getByRole("button", { name: "Commit" }))
    await act(async () => {
      resolveCommit?.()
      await Promise.resolve()
    })
    expect(screen.queryByPlaceholderText("Commit message…")).toBeNull()
  })

  it("leaves the box alone when it was edited after the commit was sent", async () => {
    act(() => openCommit("agent-a"))
    render(<CommitDialog />)
    fireEvent.change(screen.getByPlaceholderText("Commit message…"), {
      target: { value: "commit for A" },
    })
    fireEvent.click(screen.getByRole("button", { name: "Commit" }))
    act(() => setCommitDraft("the next message"))
    await act(async () => {
      resolveCommit?.()
      await Promise.resolve()
    })
    const box = screen.getByPlaceholderText(
      "Commit message…",
    ) as HTMLTextAreaElement
    expect(box.value).toBe("the next message")
  })
})

// A commit is a git write, refused by the server from a page that does not
// drive the agent, so the dialog keeps the message and offers no commit.
describe("CommitDialog while this page does not drive the agent", () => {
  it("keeps the message, refuses the commit with the reason, and gives it back on take-over", async () => {
    const { agentRowKey, registerPaneCover, resetPaneCovers } = await import(
      "@/lib/paneCover"
    )
    const { closeCommit } = await import("@/lib/store")
    act(() => openCommit("agent-a"))
    act(() => setCommitDraft("a message"))
    let retire = () => {}
    act(() => {
      retire = registerPaneCover("agent-a", "card", {
        row: agentRowKey("agent-a"),
        driver: "other",
      })
    })
    render(<CommitDialog />)
    const box = screen.getByPlaceholderText("Commit message…") as HTMLTextAreaElement
    const button = screen.getByRole("button", { name: "Commit" })
    expect(box.value).toBe("a message")
    expect(box.readOnly).toBe(true)
    expect(button.hasAttribute("disabled")).toBe(true)
    expect(
      screen.getByText(
        "This agent is active on another device, so actions that modify it are disabled. Take over the agent to use them here.",
      ),
    ).toBeTruthy()
    expect(screen.getByRole("textbox", { name: "Commit message" })).toBe(box)
    const held = document.getElementById(box.getAttribute("aria-describedby")!)!
    expect(held.textContent).toMatch(/active on another device/)
    expect(held.className).toContain("text-xs")
    fireEvent.keyDown(box, { key: "Enter", ctrlKey: true })
    expect(commit).not.toHaveBeenCalled()

    act(() => {
      retire()
      retire = registerPaneCover("agent-a", "none", {
        row: agentRowKey("agent-a"),
        driver: "this",
      })
    })
    expect(box.readOnly).toBe(false)
    expect(button.hasAttribute("disabled")).toBe(false)
    act(() => {
      retire()
      resetPaneCovers()
      closeCommit()
    })
  })
})

// A message closed without committing is kept for its agent, in this page
// only, and given back when Commit is opened for that agent again.
describe("CommitDialog: the message kept for an agent", () => {
  const box = () => screen.getByPlaceholderText("Commit message…") as HTMLTextAreaElement

  it("gives a message closed by Escape back to the same agent, and none to another", async () => {
    const { closeCommit } = await import("@/lib/store")
    act(() => openCommit("agent-keep"))
    render(<CommitDialog />)
    fireEvent.change(box(), { target: { value: "half a message" } })
    fireEvent.keyDown(box(), { key: "Escape" })
    expect(getSnapshot().commitTarget).toBeNull()
    act(() => openCommit("agent-other"))
    expect(box().value).toBe("")
    act(() => closeCommit())
    act(() => openCommit("agent-keep"))
    expect(box().value).toBe("half a message")
    act(() => closeCommit())
  })

  it("forgets the message once it is committed", async () => {
    act(() => openCommit("agent-done"))
    render(<CommitDialog />)
    fireEvent.change(box(), { target: { value: "the whole message" } })
    fireEvent.click(screen.getByRole("button", { name: "Commit" }))
    await act(async () => {
      resolveCommit?.()
      await Promise.resolve()
    })
    expect(getSnapshot().commitTarget).toBeNull()
    act(() => openCommit("agent-done"))
    expect(box().value).toBe("")
  })

  it("forgets a message closed while its commit ran, once the commit lands", async () => {
    const { closeCommit } = await import("@/lib/store")
    act(() => openCommit("agent-ran"))
    render(<CommitDialog />)
    fireEvent.change(box(), { target: { value: "sent then closed" } })
    fireEvent.click(screen.getByRole("button", { name: "Commit" }))
    act(() => closeCommit())
    await act(async () => {
      resolveCommit?.()
      await Promise.resolve()
    })
    act(() => openCommit("agent-ran"))
    expect(box().value).toBe("")
    act(() => closeCommit())
  })
})

describe("CommitDialog: structured refusals and failures", () => {
  const box = () => screen.getByPlaceholderText("Commit message…") as HTMLTextAreaElement

  it("shows 400 invalid/message at the message box, 409 in-the-way as try-again, 422 refused with chips, 500 failed hook output readable, and never loses the draft", async () => {
    const { closeCommit } = await import("@/lib/store")
    const fetchStub = stubRoutedFetch((url) => url.includes("/git/commit"))

    act(() => openCommit("agent-err"))
    render(<CommitDialog />)
    fireEvent.change(box(), { target: { value: "keep my carefully written message" } })

    // 1) 400 invalid + field: message -> shown at the message box, draft kept, no toast.
    let releaseInvalid: (resp: Response) => void = () => {}
    commit.mockImplementationOnce(realGit.git.commit)
    fetchStub.mockImplementationOnce(
      () =>
        new Promise<Response>((resolve) => {
          releaseInvalid = resolve
        }),
    )
    const submitBtn = screen.getByRole("button", { name: "Commit" })
    fireEvent.click(submitBtn)
    await vi.waitFor(() => expect(submitBtn.getAttribute("aria-busy")).toBe("true"))

    const tooLong =
      "The commit message is over the 65536-character limit. Shorten it and try again."
    releaseInvalid(
      new Response(JSON.stringify({ error: "invalid", message: tooLong }), {
        status: 400,
        headers: {
          "content-type": "application/json",
          "x-dux-reason": "invalid",
          "x-dux-field": "message",
        },
      }),
    )

    expect(await screen.findByText(tooLong)).toBeTruthy()
    expect(box().getAttribute("aria-invalid")).toBe("true")
    const described = document.getElementById(box().getAttribute("aria-describedby")!)
    expect(described?.textContent).toBe(tooLong)
    expect(box().value).toBe("keep my carefully written message")
    expect(notifyError).not.toHaveBeenCalled()
    expect(notifyWarning).not.toHaveBeenCalled()

    // Editing clears the field error while preserving the updated text.
    fireEvent.change(box(), { target: { value: "shorter message" } })
    expect(screen.queryByText(tooLong)).toBeNull()
    expect(box().getAttribute("aria-invalid")).toBeNull()

    // 2) 409 in-the-way + Retry-After -> warning box saying to try again, chips preserved, draft kept.
    const locked: Prose = [
      "Could not commit the staged changes. Git's lock ",
      chip(".git/index.lock"),
      " is held by another git process. Try again in a moment.",
    ]
    commit.mockImplementationOnce(realGit.git.commit)
    fetchStub.mockResolvedValueOnce(
      duxAnswer(409, { "x-dux-reason": "in-the-way", "retry-after": "2" }, locked),
    )
    fireEvent.click(screen.getByRole("button", { name: "Commit" }))
    expect(await screen.findByText("Try again in a moment")).toBeTruthy()
    expect(
      screen.getAllByText(".git/index.lock").some((el) => el.closest("code") !== null),
    ).toBe(true)
    expect(box().value).toBe("shorter message")
    expect(notifyError).not.toHaveBeenCalled()
    expect(notifyWarning).not.toHaveBeenCalled()

    // 3) 422 refused -> refusal box inside dialog with chips, draft kept, no toast.
    const nothingStaged: Prose = [
      "There are no staged changes in ",
      chip("feature/x"),
      " to commit. Stage at least one file and try again.",
    ]
    commit.mockImplementationOnce(realGit.git.commit)
    fetchStub.mockResolvedValueOnce(
      duxAnswer(422, { "x-dux-reason": "refused" }, nothingStaged),
    )
    fireEvent.click(screen.getByRole("button", { name: "Commit" }))
    expect(await screen.findByText(/There are no staged changes/)).toBeTruthy()
    expect(screen.getAllByText("feature/x").some((el) => el.closest("code") !== null)).toBe(true)
    expect(box().value).toBe("shorter message")
    expect(notifyError).not.toHaveBeenCalled()

    // 4) 500 failed (failing pre-commit hook) -> readable monospace log preserving newlines, draft kept.
    const hookFailure =
      "Could not commit the staged changes. pre-commit hook failed:\nsrc/app.ts:12: unused import\nFix the error and try again."
    commit.mockImplementationOnce(realGit.git.commit)
    fetchStub.mockResolvedValueOnce(
      new Response(JSON.stringify({ error: "failed", message: hookFailure }), {
        status: 500,
        headers: { "content-type": "application/json", "x-dux-reason": "failed" },
      }),
    )
    fireEvent.click(screen.getByRole("button", { name: "Commit" }))
    const logEl = await screen.findByText(/pre-commit hook failed:/)
    expect(logEl.className).toContain("whitespace-pre-wrap")
    expect(logEl.className).toContain("font-mono")
    expect(logEl.textContent).toBe(hookFailure)
    expect(box().value).toBe("shorter message")
    expect(notifyError).not.toHaveBeenCalled()

    // 4b) 423 driven -> refusal box inside dialog with dux's sentence, draft kept.
    const driven = "Firefox on Linux is driving this agent right now."
    commit.mockImplementationOnce(realGit.git.commit)
    fetchStub.mockResolvedValueOnce(
      new Response(driven, {
        status: 423,
        headers: { "content-type": "text/plain", "x-dux-reason": "driven" },
      }),
    )
    fireEvent.click(screen.getByRole("button", { name: "Commit" }))
    expect(await screen.findByText(driven)).toBeTruthy()
    expect(box().value).toBe("shorter message")
    expect(notifyError).not.toHaveBeenCalled()

    // 5) Closing the dialog while a failure is in flight raises the notice once and keeps the draft.
    let releaseAfterClose: (resp: Response) => void = () => {}
    commit.mockImplementationOnce(realGit.git.commit)
    fetchStub.mockImplementationOnce(
      () =>
        new Promise<Response>((resolve) => {
          releaseAfterClose = resolve
        }),
    )
    fireEvent.click(screen.getByRole("button", { name: "Commit" }))
    act(() => closeCommit())
    releaseAfterClose(duxAnswer(422, { "x-dux-reason": "refused" }, nothingStaged))
    await vi.waitFor(() => expect(notifyError).toHaveBeenCalledTimes(1))
    expect(notifyError).toHaveBeenCalledWith(nothingStaged)
    act(() => openCommit("agent-err"))
    expect(box().value).toBe("shorter message")
    act(() => closeCommit())
  })
})
