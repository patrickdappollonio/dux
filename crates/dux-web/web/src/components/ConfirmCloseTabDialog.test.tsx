// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"

import type { DuxState } from "@/lib/store"
import type { AgentTabView } from "@/lib/types"
import { installBootStubs } from "@/test/bootStubs"
import { goneAnswer } from "@/test/duxAnswer"

let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return { ...actual, useDux: () => mockState, closeCloseTab: vi.fn() }
})

installBootStubs()
const { ConfirmCloseTabDialog } = await import("./ConfirmCloseTabDialog")
const store = await import("@/lib/store")
const closeCloseTab = vi.mocked(store.closeCloseTab)

function tab(overrides: Partial<AgentTabView>): AgentTabView {
  return {
    id: "s1",
    provider: "claude",
    order: 0,
    working: false,
    has_output: false,
    has_live_process: true,
    ...overrides,
  }
}

// Seed the dialog to close `tabId` of a session whose tabs are `tabs`.
// `slotTabId` names the tab holding the session slot; left out, no tab does,
// which is the shape the extra-tab cases care about.
function seed(
  tabId: string,
  tabs: AgentTabView[],
  slotTabId?: string,
  pendingOrder?: string[],
) {
  mockState = {
    closeTabTarget: { sessionId: "s1", tabId },
    spine: {
      sessions: [{ id: "s1", slot_tab_id: slotTabId, tabs }],
    },
    pendingTabOrder: pendingOrder ? { s1: { ids: pendingOrder, answered: null } } : {},
    pendingSlotTab: {},
  } as unknown as DuxState
}

beforeEach(() => {
  installBootStubs()
  closeCloseTab.mockClear()
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe("ConfirmCloseTabDialog", () => {
  it("warns the agent detaches when closing its last LIVE tab (a dormant sibling doesn't count)", () => {
    seed("s1", [
      tab({ id: "s1", provider: "claude", has_live_process: true }),
      tab({ id: "b2", provider: "codex", has_live_process: false }),
    ])
    render(<ConfirmCloseTabDialog />)
    expect(screen.getByText(/last live tab, so the agent detaches/)).toBeTruthy()
    expect(screen.getByText(/This ends the/).textContent).toContain(
      "This ends the claude session",
    )
  })

  // A tab with no conversation of its own to show leaves it only in the CLI's
  // history, and a new tab starts fresh.
  it("points an untracked tab at the CLI's own history command", () => {
    seed("b2", [
      tab({ id: "s1", provider: "claude", has_live_process: true }),
      tab({ id: "b2", provider: "codex", has_live_process: true }),
    ])
    render(<ConfirmCloseTabDialog />)
    const body = screen.getByText(/deletes the tab for good/).textContent
    expect(body).toContain("a new tab starts fresh")
    expect(body).toContain("own history command")
  })

  // A tracked CLI's tab whose conversation was never used has no command to show.
  it("does not promise a command for a tracked tab dux has nothing to show for", () => {
    seed("b2", [
      tab({ id: "s1", provider: "claude", has_live_process: true }),
      tab({
        id: "b2",
        provider: "codex",
        has_live_process: true,
        conversation_tracked: true,
        close_shows_command: false,
      }),
    ])
    render(<ConfirmCloseTabDialog />)
    const body = screen.getByText(/deletes the tab for good/).textContent
    expect(body).not.toContain("dux shows the command")
    expect(body).toContain("own history command")
  })

  // A used, tracked conversation's close names the command that opens it.
  it("tells a closer of a used conversation that dux shows the command afterwards", () => {
    seed("b2", [
      tab({ id: "s1", provider: "claude", has_live_process: true }),
      tab({
        id: "b2",
        provider: "codex",
        has_live_process: true,
        conversation_tracked: true,
        close_shows_command: true,
      }),
    ])
    render(<ConfirmCloseTabDialog />)
    const body = screen.getByText(/deletes the tab for good/).textContent
    expect(body).toContain("dux shows the command that opens it again")
    expect(body).not.toContain("history command")
  })

  it("shows no detach warning when a live sibling keeps the agent running", () => {
    seed("s1", [
      tab({ id: "s1", provider: "claude", has_live_process: true }),
      tab({ id: "b2", provider: "codex", has_live_process: true }),
    ])
    render(<ConfirmCloseTabDialog />)
    expect(screen.getByText("Close tab?")).toBeTruthy()
    expect(screen.queryByText(/the agent detaches/)).toBeNull()
  })

  // The closed tab itself is DORMANT (has_live_process: false, liveTabs counts 0
  // among OTHER tabs): the `liveTabs === 0` branch of `willDetach`. Closing an
  // already-dormant tab is still meaningful: it deletes the
  // dormant tab's row (or, for the session-slot tab, its slot) outright.
  it("shows no detach warning when closing an already-dormant tab that has a live sibling", () => {
    seed("b2", [
      tab({ id: "s1", provider: "claude", has_live_process: true }),
      tab({ id: "b2", provider: "codex", has_live_process: false }),
    ])
    render(<ConfirmCloseTabDialog />)
    expect(screen.getByText("Close tab?")).toBeTruthy()
    expect(screen.queryByText(/the agent detaches/)).toBeNull()
  })

  it("warns the agent detaches when closing an already-dormant tab with no live sibling", () => {
    seed("b2", [
      tab({ id: "s1", provider: "claude", has_live_process: false }),
      tab({ id: "b2", provider: "codex", has_live_process: false }),
    ])
    render(<ConfirmCloseTabDialog />)
    expect(screen.getByText(/last live tab, so the agent detaches/)).toBeTruthy()
  })

  // Closing the tab in the session slot is not refused any more: the slot moves
  // to the leftmost other tab, and the copy has to say so and name it, or
  // the user cannot tell this close apart from an extra tab's.
  it("says which tab takes the slot when closing the agent's first tab", () => {
    seed(
      "t1",
      [
        tab({ id: "t1", provider: "claude", has_live_process: true }),
        tab({ id: "t2", provider: "codex", has_live_process: true }),
      ],
      "t1",
    )
    render(<ConfirmCloseTabDialog />)
    const body = screen.getByText(/This ends the/)
    expect(body.textContent).toContain("This ends the claude session")
    expect(screen.getByText("claude", { selector: "code" })).toBeTruthy()
    expect(body.textContent).toMatch(
      /Codex takes its place as the agent’s first tab/,
    )
    expect(screen.getByText("Codex", { selector: "code" })).toBeTruthy()
  })

  // Two tabs on the same provider are told apart by the strip's own suffix, and
  // the sentence has to use it: "codex" names two pills, "Codex 2" names one.
  it("names the successor the way the strip labels it when providers repeat", () => {
    seed(
      "t1",
      [
        tab({ id: "t1", provider: "codex", has_live_process: true }),
        tab({ id: "t2", provider: "codex", has_live_process: true }),
      ],
      "t1",
    )
    render(<ConfirmCloseTabDialog />)
    const body = screen.getByText(/This ends the/)
    expect(body.textContent).toContain("This ends the codex session")
    expect(body.textContent).toMatch(
      /Codex 2 takes its place as the agent’s first tab/,
    )
    expect(screen.getByText("Codex 2", { selector: "code" })).toBeTruthy()
  })

  it("names the leftmost tab of the strip on screen while a drag is unconfirmed", () => {
    seed(
      "t1",
      [
        tab({ id: "t1", provider: "claude" }),
        tab({ id: "t2", provider: "codex" }),
        tab({ id: "t3", provider: "opencode" }),
      ],
      "t1",
      ["t3", "t1", "t2"],
    )
    render(<ConfirmCloseTabDialog />)
    expect(screen.getByText("Opencode", { selector: "code" })).toBeTruthy()
  })

  it("says nothing about a successor when closing an extra tab", () => {
    seed(
      "t2",
      [
        tab({ id: "t1", provider: "claude", has_live_process: true }),
        tab({ id: "t2", provider: "codex", has_live_process: true }),
      ],
      "t1",
    )
    render(<ConfirmCloseTabDialog />)
    expect(screen.queryByText(/takes its place/)).toBeNull()
  })

  // Both facts at once: the successor is dormant, so the close takes the
  // agent's last live process AND hands the slot on.
  it("says both when the first tab's close detaches the agent onto a dormant successor", () => {
    seed(
      "t1",
      [
        tab({ id: "t1", provider: "claude", has_live_process: true }),
        tab({ id: "t2", provider: "codex", has_live_process: false }),
      ],
      "t1",
    )
    render(<ConfirmCloseTabDialog />)
    expect(screen.getByText(/last live tab, so the agent detaches/)).toBeTruthy()
    const body = screen.getByText(/This ends the/)
    expect(body.textContent).toContain("This ends the claude session")
    expect(screen.getByText("claude", { selector: "code" })).toBeTruthy()
    expect(body.textContent).toMatch(
      /Codex takes its place as the agent’s first tab/,
    )
    expect(screen.getByText("Codex", { selector: "code" })).toBeTruthy()
  })

  // The vanished-target guard: the tab (or its session) disappearing from the
  // ViewModel while the dialog is open must close it instead of leaving a
  // stale confirm pointed at a gone target.
  it("closes itself when the target tab is gone from the ViewModel", () => {
    seed("gone-tab", [tab({ id: "s1", provider: "claude" })])
    render(<ConfirmCloseTabDialog />)
    expect(screen.queryByText("Close tab?")).toBeNull()
    expect(closeCloseTab).toHaveBeenCalled()
  })

  it("stays open (and does not self-close) while the target tab still exists", () => {
    seed("s1", [tab({ id: "s1", provider: "claude" })])
    render(<ConfirmCloseTabDialog />)
    expect(screen.getByText("Close tab?")).toBeTruthy()
    expect(closeCloseTab).not.toHaveBeenCalled()
  })

  // Through the real store and client: the server's refusal because somebody
  // else is attached keeps the dialog open naming them, focus goes back to
  // Cancel, and only Close tab anyway sends `force_connected` with the keys shown.
  it("names who is attached when the close is refused, and closes over them only through the override", async () => {
    seed("s1", [tab({ id: "s1", provider: "claude" })])
    Object.assign(mockState.spine!.sessions[0], { title: "fix-auth" })
    const answers = [
      {
        status: 409,
        reason: "attached",
        body: {
          error: "attached",
          blockers: [
            {
              surface: "browser",
              device: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) Safari/605.1.15",
              address: "100.64.0.2",
              verified: true,
              driving: false,
              target: { kind: "tab", id: "s1", agent: "s1" },
              key: "k1",
            },
          ],
        },
      },
      { status: 200, reason: null, body: { detached: true } },
    ]
    // The real store behind the dialog keeps its own boot running on real
    // timers (its app socket reconnecting, then asking the sign-in status), and
    // those requests land on whichever fetch is stubbed at the time. Only the
    // close route takes a scripted answer; everything else stays offline.
    const closeRoute = "/api/v1/sessions/s1/tabs/s1"
    const fetchMock = vi.fn(async (input: unknown) => {
      if (!String(input).startsWith(closeRoute)) throw new Error("offline test")
      const answer = answers.shift()!
      return {
        ok: answer.status < 300,
        status: answer.status,
        text: async () => JSON.stringify(answer.body),
        headers: { get: (name: string) => (name === "x-dux-reason" ? answer.reason : null) },
      }
    })
    vi.stubGlobal("fetch", fetchMock)
    render(<ConfirmCloseTabDialog />)

    fireEvent.click(screen.getByRole("button", { name: "Close tab" }))
    // The refusal travels the real store and client, which takes longer than
    // the default wait when the machine is busy.
    const override = await screen.findByRole(
      "button",
      { name: "Close tab anyway" },
      { timeout: 5000 },
    )
    expect(document.activeElement).toBe(
      screen.getByRole("button", { name: "Cancel" }),
    )
    expect(screen.getByText("Safari on macOS").tagName).toBe("CODE")
    expect(screen.getByText(/at 100\.64\.0\.2, lost its connection while in tab/)).toBeTruthy()
    expect(closeCloseTab).not.toHaveBeenCalled()

    fireEvent.click(override)
    await vi.waitFor(() => expect(closeCloseTab).toHaveBeenCalled(), { timeout: 5000 })
    const urls = fetchMock.mock.calls
      .map((call) => String(call[0]))
      .filter((url) => url.startsWith(closeRoute))
    expect(urls).toEqual([
      "/api/v1/sessions/s1/tabs/s1",
      "/api/v1/sessions/s1/tabs/s1?force_connected=k1",
    ])
  })

  // Through the real store and client: the button loads until dux answers, a
  // refusal leaves the dialog open with dux's own sentence, and the next press
  // that dux takes closes it.
  it("waits for dux's answer and stays open with its sentence when the close is refused", async () => {
    seed("s1", [tab({ id: "s1", provider: "claude" })])
    let answer: (reply: unknown) => void = () => {}
    const replies: Promise<unknown>[] = [
      new Promise((resolve) => (answer = resolve)),
      Promise.resolve({
        ok: true,
        status: 200,
        text: async () => JSON.stringify({ detached: true }),
        headers: { get: () => null },
      }),
    ]
    const closeRoute = "/api/v1/sessions/s1/tabs/s1"
    const fetchMock = vi.fn(async (input: unknown) => {
      if (!String(input).startsWith(closeRoute)) throw new Error("offline test")
      return replies.shift()
    })
    vi.stubGlobal("fetch", fetchMock)
    render(<ConfirmCloseTabDialog />)

    const button = screen.getByRole("button", { name: "Close tab" })
    fireEvent.click(button)
    await vi.waitFor(() => expect(button.getAttribute("aria-busy")).toBe("true"))
    fireEvent.click(button)
    answer({
      ok: false,
      status: 423,
      text: async () => "Firefox on Linux is driving fix-auth right now.",
      headers: { get: (name: string) => (name === "x-dux-reason" ? "driven" : null) },
    })
    expect(
      await screen.findByText("Firefox on Linux is driving fix-auth right now.", undefined, {
        timeout: 5000,
      }),
    ).toBeTruthy()
    expect(closeCloseTab).not.toHaveBeenCalled()
    expect(button.getAttribute("aria-busy")).toBeNull()

    fireEvent.click(button)
    await vi.waitFor(() => expect(closeCloseTab).toHaveBeenCalled(), { timeout: 5000 })
    expect(
      fetchMock.mock.calls.filter((call) => String(call[0]).startsWith(closeRoute)),
    ).toHaveLength(2)
  })

  it("closes when dux answers that the tab no longer exists", async () => {
    seed("s1", [tab({ id: "s1", provider: "claude" })])
    const closeRoute = "/api/v1/sessions/s1/tabs/s1"
    const fetchMock = vi.fn(async (input: unknown) => {
      if (!String(input).startsWith(closeRoute)) throw new Error("offline test")
      return goneAnswer("tab")
    })
    vi.stubGlobal("fetch", fetchMock)
    render(<ConfirmCloseTabDialog />)
    fireEvent.click(screen.getByRole("button", { name: "Close tab" }))
    await vi.waitFor(() => expect(closeCloseTab).toHaveBeenCalled(), { timeout: 3000 })
    expect(fetchMock).toHaveBeenCalled()
  })

  it("links to the docs, safely, in a new tab", () => {
    seed("s1", [tab({ id: "s1", provider: "claude" })])
    render(<ConfirmCloseTabDialog />)
    const link = screen.getByRole("link", { name: /how closing a tab works/i })
    expect(link.getAttribute("href")).toBe(
      "https://getdux.app/docs/agent-tabs#closing-a-tab-is-one-way",
    )
    expect(link.getAttribute("target")).toBe("_blank")
    // noopener/noreferrer: don't hand the docs tab a window.opener back into dux.
    expect(link.getAttribute("rel")).toContain("noopener")
    expect(link.getAttribute("rel")).toContain("noreferrer")
  })
})
