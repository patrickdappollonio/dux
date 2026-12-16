// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, render, screen } from "@testing-library/react"

const startStoppedAgent = vi.fn()
const startNewConversation = vi.fn()
const selectTab = vi.fn()
vi.mock("@/lib/store", () => ({
  selectTab,
  startStoppedAgent,
  startNewConversation,
  // Nothing drives the agent in these cases, so its Start is a live button.
  useDux: () => ({ spine: null, bootstrap: null }),
  useDuxSelector: () => false,
}))

const { StoppedAgentBand, StoppedAgentShortCard } = await import("./StoppedAgentParts")
const { noteServerClock, resetServerClockForTests } = await import("@/lib/serverClock")

afterEach(() => {
  cleanup()
  resetServerClockForTests()
  vi.clearAllMocks()
})

const TAB = {
  id: "t1",
  provider: "copilot",
  order: 0,
  working: false,
  typing: false,
  needs_attention: false,
  has_output: false,
  has_live_process: false,
  conversation_tracked: true,
}

describe("StoppedAgentBand", () => {
  it("says why a blocked first tab started nothing, naming the agent in the way", () => {
    noteServerClock(1_000)
    render(
      <StoppedAgentBand
        sessionId="s1"
        withStart={false}
        slotTab={{
          id: "s1-slot",
          provider: "copilot",
          order: 0,
          working: false,
          typing: false,
          needs_attention: false,
          has_output: false,
          has_live_process: false,
          last_run_failed: true,
          last_run_verdict: {
            ending: "conversation_blocked",
            blocked: {
              reason: "open_in_another_tab",
              session_id: "s2",
              tab_id: "t9",
              agent_label: "other-agent",
            },
            ended_at: 1_000,
            excerpt: [],
          },
        }}
      />,
    )
    const band = screen.getByTestId("stopped-agent-band").textContent ?? ""
    expect(band).toMatch(/This conversation is open in a tab of other-agent\./)
    expect(band).not.toMatch(/non-zero exit/)
    expect(screen.getByText("other-agent").tagName).toBe("CODE")
  })
})

describe("StoppedAgentShortCard", () => {
  it("says a start beside a folder neighbour goes new instead of continuing", () => {
    render(
      <StoppedAgentShortCard
        sessionId="s1"
        tab={{
          ...TAB,
          provider: "mycli",
          conversation_tracked: false,
          start_note: [
              "Starting it starts a new conversation, because agent ",
              { name: "first-title", quoted: true },
              " in the same folder has run ",
              { name: "mycli", quoted: false },
              " too, and ",
              { name: "mycli", quoted: false },
              " continues one conversation per folder.",
            ],
        }}
      />,
    )
    const card = screen.getByTestId("stopped-agent-short-card").textContent ?? ""
    expect(card).toMatch(/Starting it starts a new conversation, because agent first-title/)
    expect(card).not.toMatch(/last conversation/)
  })

  it("offers what the full card offers when the conversation is open in another tab", () => {
    render(
      <StoppedAgentShortCard
        sessionId="s1"
        tab={{
          ...TAB,
          last_run_failed: true,
          last_run_verdict: {
            ending: "conversation_blocked",
            blocked: {
              reason: "open_in_another_tab",
              session_id: "s2",
              tab_id: "t9",
              agent_label: "other-agent",
            },
            ended_at: 1_000,
            excerpt: [],
          },
        }}
      />,
    )
    const body = document.body.textContent ?? ""
    expect(body).toMatch(/Starting it reopens its conversation\./)
    expect(body).not.toMatch(/picks up its last conversation/)
    act(() => screen.getByText("Go to that tab").click())
    expect(selectTab).toHaveBeenCalledWith("s2", "t9")
    act(() => screen.getByText("Start a new conversation").click())
    expect(startNewConversation).toHaveBeenCalledWith("s1", "t1")
    act(() => screen.getByText("Try again").click())
    expect(startStoppedAgent).toHaveBeenCalledWith("s1", "t1")
  })

  it("offers Start alone for an agent that is simply stopped", () => {
    render(<StoppedAgentShortCard sessionId="s1" tab={{ ...TAB, conversation_tracked: false }} />)
    const body = document.body.textContent ?? ""
    expect(body).toMatch(/Start picks up its last conversation\./)
    expect(screen.queryByText("Start a new conversation")).toBeNull()
    expect(screen.queryByText("Go to that tab")).toBeNull()
    expect(screen.getByText("Start")).toBeTruthy()
  })
})
