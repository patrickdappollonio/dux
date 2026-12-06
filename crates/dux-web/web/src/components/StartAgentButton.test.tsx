// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"

vi.mock("@/hooks/use-agent-active-elsewhere", () => ({
  useAgentChangeBlockById: () => null,
  useRowDriverLabel: () => null,
  agentChangeBlockReason: () => "",
  startAgentBlockHint: () => "",
}))

const { StartAgentButton } = await import("./StartAgentButton")

afterEach(() => cleanup())

describe("StartAgentButton", () => {
  it("keeps its wait with the tab it was pressed for", async () => {
    let answer: () => void = () => {}
    const onStart = vi.fn(() => new Promise<void>((resolve) => (answer = resolve)))
    const at = (sessionId: string, tabId: string) => (
      <StartAgentButton sessionId={sessionId} tabId={tabId} onStart={onStart} place="card">
        Start
      </StartAgentButton>
    )
    const start = () => screen.getByRole("button", { name: "Start" })
    const { rerender } = render(at("s1", "t1"))
    fireEvent.click(start())
    expect(start().getAttribute("aria-busy")).toBe("true")

    rerender(at("s1", "t2"))
    expect(start().getAttribute("aria-busy")).toBeNull()
    rerender(at("s2", "t1"))
    expect(start().getAttribute("aria-busy")).toBeNull()

    rerender(at("s1", "t1"))
    expect(start().getAttribute("aria-busy")).toBe("true")
    answer()
    await vi.waitFor(() => expect(start().getAttribute("aria-busy")).toBeNull())
  })
})
