// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"

const startDormantTab = vi.fn()
vi.mock("@/lib/store", () => ({
  startDormantTab,
  // Nothing drives the agent here, so no device is named.
  useDuxSelector: () => null,
  // `Welcome` reads the tips off the bootstrap document.
  useDux: () => ({ bootstrap: { welcome_tips: ["Try the `cog` menu"] } }),
}))

const { DormantTabSurface } = await import("./DormantTabSurface")
const { noteServerClock, resetServerClockForTests } = await import("@/lib/serverClock")

// The server's run clock as the document under test arrived with it.
const CLOCK = 1_000

beforeEach(() => noteServerClock(CLOCK))

afterEach(() => {
  cleanup()
  startDormantTab.mockClear()
  resetServerClockForTests()
})

describe("DormantTabSurface", () => {
  // Parity with the terminal UI, which has always shown its idle screen for a
  // tab that is merely not running. A card headed "this tab isn't running" told
  // the user what the empty pane already said.
  it("shows the idle screen with a start action for a tab with no verdict", () => {
    render(
      <DormantTabSurface sessionId="s1" tabId="b2" provider="claude" />,
    )
    expect(screen.getByLabelText("dux")).toBeTruthy()
    expect(document.body.textContent ?? "").toMatch(/Try the cog menu/)
    expect(document.body.textContent ?? "").toMatch(/most recent conversation/)
    // Not the diagnosis card.
    expect(document.body.textContent ?? "").not.toMatch(/last run/i)
  })

  it("says a start beside a folder neighbour goes new instead of continuing", () => {
    render(
      <DormantTabSurface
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
  })

  it("starts the tab from the idle screen's button", () => {
    render(<DormantTabSurface sessionId="s1" tabId="b2" provider="claude" />)
    fireEvent.click(screen.getByText("Start session"))
    expect(startDormantTab).toHaveBeenCalledWith("s1", "b2")
  })

  it("shows the diagnosis card for a tab whose last run ended badly", () => {
    render(
      <DormantTabSurface
        sessionId="s1"
        tabId="b2"
        provider="codex"
        lastRunFailed
        lastRunVerdict={{
          ending: "exited",
          status: 1,
          ended_at: CLOCK,
          excerpt: ["already has an active writer"],
        }}
      />,
    )
    const body = document.body.textContent ?? ""
    expect(body).toMatch(/last run exited with status 1/i)
    expect(body).toMatch(/Last output/)
    expect(body).toMatch(/already has an active writer/)
    // The idle screen's wordmark is NOT painted behind the card.
    expect(screen.queryByLabelText("dux")).toBeNull()
  })

  // A healthy tab on the live wire carries an explicit null rather than an
  // absent key, and that must route to the idle screen like any other healthy
  // tab rather than tripping a truthiness check somewhere.
  it("treats an explicit null verdict as no verdict", () => {
    render(
      <DormantTabSurface
        sessionId="s1"
        tabId="b2"
        provider="claude"
        lastRunVerdict={null}
      />,
    )
    expect(screen.getByLabelText("dux")).toBeTruthy()
  })
})
