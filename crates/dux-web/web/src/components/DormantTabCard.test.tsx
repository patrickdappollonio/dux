// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, render, screen } from "@testing-library/react"

const startDormantTab = vi.fn()
const startNewConversation = vi.fn()
const selectTab = vi.fn()
vi.mock("@/lib/store", () => ({
  selectTab,
  startDormantTab,
  startNewConversation,
  // Nothing drives the agent in these cases, so its Start is a live button.
  useDux: () => ({ spine: null }),
  useDuxSelector: () => false,
}))

const { DormantTabCard } = await import("./DormantTabCard")
const { noteServerClock, resetServerClockForTests } = await import("@/lib/serverClock")

// The server's run clock as the document under test arrived with it.
const CLOCK = 1_000

beforeEach(() => noteServerClock(CLOCK))

afterEach(() => {
  cleanup()
  resetServerClockForTests()
  vi.useRealTimers()
})

describe("DormantTabCard", () => {
  it("says a tracked tab reopens its own conversation", () => {
    render(<DormantTabCard sessionId="s1" tabId="b2" provider="copilot" conversationTracked />)
    const body = document.body.textContent ?? ""
    expect(body).toMatch(/Starting it reopens this tab’s conversation\./)
    expect(body).not.toMatch(/most recent conversation/)
  })

  it("says a start beside a folder neighbour goes new, naming that agent", () => {
    render(
      <DormantTabCard
        sessionId="s1"
        tabId="b2"
        provider="mycli"
        startNote={[
            "Starting it starts a new conversation, because agent ",
            { name: "first-title", quoted: true },
            " in the same folder has run ",
            { name: "mycli", quoted: false },
            " too, and ",
            { name: "mycli", quoted: false },
            " continues one conversation per folder.",
          ]}
      />,
    )
    const body = document.body.textContent ?? ""
    expect(body).toMatch(/Starting it starts a new conversation, because agent first-title/)
    expect(body).not.toMatch(/most recent conversation/)
    expect(screen.getByText("first-title").tagName).toBe("CODE")
  })

  it("offers to try again or start a new conversation when the reopen found nothing", () => {
    render(
      <DormantTabCard
        sessionId="s1"
        tabId="b2"
        provider="copilot"
        conversationTracked
        lastRunVerdict={{
          ending: "conversation_missing",
          wording: "gone",
          ended_at: CLOCK,
          excerpt: ["Error: No session, task, or name matched 'x'."],
        }}
      />,
    )
    const body = document.body.textContent ?? ""
    expect(body).toMatch(/could not be reopened moments ago: the CLI says it does not exist/)
    expect(body).toMatch(/No session, task, or name matched/)
    act(() => screen.getByText("Start a new conversation").click())
    expect(startNewConversation).toHaveBeenCalledWith("s1", "b2")
    act(() => screen.getByText("Try again").click())
    expect(startDormantTab).toHaveBeenCalledWith("s1", "b2")
  })

  it("names the agent whose tab has the conversation", () => {
    render(
      <DormantTabCard
        sessionId="s1"
        tabId="b2"
        provider="copilot"
        conversationTracked
        lastRunVerdict={{
          ending: "conversation_blocked",
          blocked: {
            reason: "open_in_another_tab",
            session_id: "s2",
            tab_id: "t9",
            agent_label: "other-agent",
          },
          ended_at: CLOCK,
          excerpt: [],
        }}
      />,
    )
    const body = document.body.textContent ?? ""
    expect(body).toMatch(/This conversation is open in a tab of other-agent\./)
    expect(screen.getByText("other-agent").tagName).toBe("CODE")
    expect(screen.getByText("Start a new conversation")).toBeTruthy()
    act(() => screen.getByText("Go to that tab").click())
    expect(selectTab).toHaveBeenCalledWith("s2", "t9")
  })

  it("says only that the run ended first when the CLI did not say the conversation is missing", () => {
    render(
      <DormantTabCard
        sessionId="s1"
        tabId="b2"
        provider="copilot"
        conversationTracked
        lastRunVerdict={{
          ending: "conversation_missing",
          wording: "did_not_open",
          ended_at: CLOCK,
          excerpt: ["Error: network unreachable"],
        }}
      />,
    )
    const body = document.body.textContent ?? ""
    expect(body).toMatch(/Its last run ended moments ago before this tab’s conversation opened/)
    expect(body).not.toMatch(/could not be reopened/)
    expect(body).toMatch(/network unreachable/)
    expect(screen.queryByText("Go to that tab")).toBeNull()
  })

  // Launching a dormant tab picks up that provider's most recent conversation
  // when it is the sole live-or-launching tab of that provider, so the card must
  // state that rule rather than claim a conversation is never restored.
  it("states the per-provider resume rule", () => {
    render(<DormantTabCard sessionId="s1" tabId="b2" provider="claude" />)
    const body = document.body.textContent ?? ""
    expect(body).toMatch(/most recent conversation/)
    expect(body).toMatch(/already running/)
    expect(body).not.toMatch(/doesn’t restore/)
  })

  // Neutral on purpose: a non-zero exit is often the user quitting the CLI, so
  // the sentence reports what dux saw and what it therefore did not do, and
  // never accuses the provider of crashing.
  it("with no verdict from the server, falls back to a sentence that does not accuse the provider", () => {
    render(
      <DormantTabCard sessionId="s1" tabId="b2" provider="claude" />,
    )
    const body = document.body.textContent ?? ""
    // The flag with no verdict beside it is an OLDER SERVER: this build always
    // publishes the two together. The generic sentence stays for exactly that
    // case (and for a verdict this build cannot word), and is unreachable
    // otherwise.
    expect(body).toMatch(/last run ended with an error or a non-zero exit/i)
    expect(body).toMatch(/didn\u2019t start it again on its own/i)
    expect(body).not.toMatch(/crash/i)
    expect(body).not.toMatch(/Last output/)
    // The way forward is unchanged, so the rest of the card still reads the same.
    expect(body).toMatch(/most recent conversation/)
    expect(screen.getByText("Start session")).toBeTruthy()
  })

  // The case this whole feature exists for: `codex resume --last` exits 1 in a
  // fifth of a second and says why on its way out. The card must carry both the
  // ending and that line, or the user has nothing to act on.
  it("states the ending, its age, and the run's last output", () => {
    render(
      <DormantTabCard
        sessionId="s1"
        tabId="b2"
        provider="codex"
        lastRunVerdict={{
          ending: "exited",
          status: 1,
          ended_at: CLOCK - 120,
          excerpt: [
            "Error: Failed to resume session",
            "already has an active writer",
          ],
        }}
      />,
    )
    const body = document.body.textContent ?? ""
    expect(body).toMatch(/last run exited with status 1 about 2 minutes ago/i)
    expect(body).toMatch(/didn\u2019t start it again on its own/i)
    expect(body).toMatch(/Last output/)
    expect(body).toMatch(/already has an active writer/)
    expect(body).toMatch(/most recent conversation/)
    expect(screen.getByText("Start session")).toBeTruthy()
  })

  // A launch that never came up has no screen to excerpt, so the spawn error is
  // the whole diagnosis and no empty output block is drawn.
  it("states a failed launch's error and shows no output block", () => {
    render(
      <DormantTabCard
        sessionId="s1"
        tabId="b2"
        provider="claude"
        lastRunVerdict={{
          ending: "launch_failed",
          error: "no such file or directory",
          ended_at: CLOCK - 3,
          excerpt: [],
        }}
      />,
    )
    const body = document.body.textContent ?? ""
    expect(body).toMatch(
      /could not be launched moments ago: no such file or directory/i,
    )
    expect(body).not.toMatch(/Last output/)
  })

  // A clean exit that was over in a blink counts as a bad ending, and the card
  // has to say why a status of 0 is being treated as a failure at all.
  it("explains a clean exit that was over in a blink", () => {
    render(
      <DormantTabCard
        sessionId="s1"
        tabId="b2"
        provider="claude"
        lastRunVerdict={{
          ending: "rapid_clean_exit",
          ended_at: CLOCK,
          excerpt: [],
        }}
      />,
    )
    expect(document.body.textContent ?? "").toMatch(
      /ended moments ago in under five seconds with status 0, which dux treats as a run that never came up/i,
    )
  })

  // An `exited` verdict with no status is a server that did not report one.
  // Printing "status 0" there would invent the single most misleading number
  // available: zero is what a run that SUCCEEDED exits with.
  it("never fabricates a status for an exited verdict that carries none", () => {
    render(
      <DormantTabCard
        sessionId="s1"
        tabId="b2"
        provider="claude"
        lastRunVerdict={{
          ending: "exited",
          status: null,
          ended_at: CLOCK - 5,
          excerpt: [],
        }}
      />,
    )
    const body = document.body.textContent ?? ""
    expect(body).not.toMatch(/status 0/)
    expect(body).toMatch(/ended with an error or a non-zero exit/i)
  })

  // A kind this build has never heard of must not reach a person as a wire
  // string; it falls back to the sentence the card had before verdicts existed.
  it("falls back to the generic sentence for an unknown ending", () => {
    render(
      <DormantTabCard
        sessionId="s1"
        tabId="b2"
        provider="claude"
        lastRunVerdict={{
          ending: "signalled_by_the_kernel",
          ended_at: CLOCK - 5,
          excerpt: [],
        }}
      />,
    )
    const body = document.body.textContent ?? ""
    expect(body).toMatch(/ended with an error or a non-zero exit/i)
    expect(body).not.toMatch(/signalled_by_the_kernel/)
  })

  // The server sends the verdict once and never again while nothing changes,
  // so the age has to move here: the card ages it on its own clock.
  it("ages the verdict as time passes, with no new document", () => {
    vi.useFakeTimers()
    noteServerClock(CLOCK)
    render(
      <DormantTabCard
        sessionId="s1"
        tabId="b2"
        provider="claude"
        lastRunVerdict={{ ending: "exited", status: 1, ended_at: CLOCK, excerpt: [] }}
      />,
    )
    expect(document.body.textContent ?? "").toMatch(/status 1 moments ago/)
    act(() => {
      vi.advanceTimersByTime(3 * 60 * 1000)
    })
    expect(document.body.textContent ?? "").toMatch(/status 1 about 3 minutes ago/)
  })

  // A document that has not said what the server's clock reads leaves no honest
  // age to print, so the card keeps to the sentence that names none.
  it("names no age before the server's clock is known", () => {
    resetServerClockForTests()
    render(
      <DormantTabCard
        sessionId="s1"
        tabId="b2"
        provider="claude"
        lastRunVerdict={{ ending: "exited", status: 1, ended_at: CLOCK, excerpt: [] }}
      />,
    )
    const body = document.body.textContent ?? ""
    expect(body).toMatch(/ended with an error or a non-zero exit/i)
    expect(body).not.toMatch(/ago/)
  })

  it("links to the resume docs, safely, in a new tab", () => {
    render(<DormantTabCard sessionId="s1" tabId="b2" provider="claude" />)
    const link = screen.getByRole("link", { name: /how resume works/i })
    expect(link.getAttribute("href")).toBe(
      "https://getdux.app/docs/agent-tabs#how-resume-works",
    )
    expect(link.getAttribute("target")).toBe("_blank")
    expect(link.getAttribute("rel")).toContain("noopener")
    expect(link.getAttribute("rel")).toContain("noreferrer")
  })
})
