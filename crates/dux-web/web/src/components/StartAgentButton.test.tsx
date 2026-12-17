// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"

const driver = vi.hoisted(() => ({ block: null as string | null }))

vi.mock("@/hooks/use-agent-active-elsewhere", () => ({
  useAgentChangeBlockById: () => driver.block,
  useRowDriverLabel: () => null,
  agentChangeBlockReason: () => "Another device is driving this agent.",
  startAgentBlockHint: () => "Another device is driving.",
}))

const { StartAgentButton } = await import("./StartAgentButton")

afterEach(() => {
  cleanup()
  driver.block = null
})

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

  it("sets a full reason on a line of its own after the actions of a wrapping row", () => {
    driver.block = "driven"
    render(
      <div className="flex flex-wrap">
        <StartAgentButton sessionId="s1" tabId="t1" onStart={() => {}} place="card">
          Start
        </StartAgentButton>
        <button>Second</button>
      </div>,
    )
    const reason = screen.getByText("Another device is driving this agent.").parentElement
    expect(reason?.className).toContain("order-last")
    expect(reason?.className).toContain("w-full")
    expect(screen.getByRole("button", { name: "Start" }).hasAttribute("disabled")).toBe(true)
  })
})
