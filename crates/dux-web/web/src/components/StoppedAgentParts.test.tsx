// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import { cleanup, render, screen } from "@testing-library/react"

vi.mock("@/lib/store", () => ({
  startStoppedAgent: vi.fn(),
  useDux: () => ({ spine: null, bootstrap: null }),
  useDuxSelector: () => false,
}))

const { StoppedAgentBand } = await import("./StoppedAgentParts")
const { noteServerClock, resetServerClockForTests } = await import("@/lib/serverClock")

afterEach(() => {
  cleanup()
  resetServerClockForTests()
})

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
