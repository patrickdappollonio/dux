// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react"
import { afterEach, describe, expect, it, vi } from "vitest"

import type { AttachedBlocker } from "@/lib/attached"
import { calloutAround } from "@/test/callout"

vi.mock("@/lib/store", () => ({ useDux: () => ({ spine: null }) }))

const { AttachedSection, DrivenElsewhereSection } = await import("./AttachedSection")
const { guardedConfirmAction } = await import("./guardedConfirmAction")
const { useAttachedOverride } = await import("@/hooks/use-attached-override")

function blocker(key: string, driving: boolean): AttachedBlocker {
  return {
    surface: "browser",
    device: "Mozilla/5.0 (X11; Linux x86_64; rv:126.0) Gecko/20100101 Firefox/126.0",
    address: "10.0.0.7",
    verified: true,
    driving,
    target: { kind: "tab", id: `${key}-slot`, agent: key },
    key,
  }
}

afterEach(cleanup)

describe("a guarded dialog told who is in the way", () => {
  it("offers no way past a device that is driving, and says to take over first", () => {
    const blockers = [blocker("a", true), blocker("b", false)]
    render(<AttachedSection blockers={blockers} />)
    expect(screen.getByText(/only the device driving it can change it\. Take it over/)).toBeTruthy()
    expect(screen.getByText(/typing in tab/)).toBeTruthy()
    expect(screen.getByText(/lost its connection while in tab/)).toBeTruthy()
    const action = guardedConfirmAction({ verb: "Remove", blockers, pending: false, onConfirm: () => {} })
    expect(action.label).toBe("Remove")
    expect(action.disabledReason).not.toBeNull()
  })

  it("offers to go ahead over a device that lost its connection while looking at it", () => {
    const blockers = [blocker("b", false)]
    render(<AttachedSection blockers={blockers} />)
    expect(screen.queryByText(/Take it over/)).toBeNull()
    const action = guardedConfirmAction({ verb: "Remove", blockers, pending: false, onConfirm: () => {} })
    expect(action.label).toBe("Remove anyway")
    expect(action.disabledReason).toBeNull()
  })

  it("names every device that drives, and says so of each row it would change", () => {
    const base = { verb: "Remove", pending: false, onConfirm: () => {} }
    const tui: AttachedBlocker = {
      ...blocker("b", true),
      surface: "terminal_ui",
      device: null,
      target: { kind: "terminal", id: "term-3" },
    }
    expect(
      guardedConfirmAction({ ...base, blockers: [blocker("a", true), tui] }).disabledReason,
    ).toBe(
      "Firefox on Linux and the dux TUI are driving agents or terminals this would change. Take them over on this device first.",
    )
    expect(
      guardedConfirmAction({ ...base, blockers: [tui] }).disabledReason,
    ).toBe("The dux TUI is driving this right now. Take it over on this device first.")
  })
})

describe("what is known to be driven before anything is sent", () => {
  // The change would be refused and loses nothing, so it is a warning callout
  // with the devices listed inside it; it is there when the dialog opens, so a
  // note and not an alert.
  it("says the refusal in one warning callout that holds the list", () => {
    render(
      <DrivenElsewhereSection
        driven={[
          { kind: "agent", name: "feat/login", device: "Firefox on Linux" },
          { kind: "terminal", name: "Terminal 2", device: null },
        ]}
      />,
    )
    const read = calloutAround(screen.getByText(/Another device is driving this right now/))
    expect(read?.tone).toBe("warning")
    expect(read?.role).toBe("note")
    expect(read?.element.querySelectorAll("li")).toHaveLength(2)
    expect(read?.element.textContent).toContain("Terminal 2, driven from another device")
  })
})

describe("the refusal after a destructive press", () => {
  function Harness({ refuse }: { refuse: AttachedBlocker[] | null }) {
    const { blockers, cancelRef, confirm } = useAttachedOverride(true, "agent-1")
    return (
      <div>
        <button onClick={() => void confirm(async () => refuse)}>Delete</button>
        <button ref={cancelRef}>Cancel</button>
        <AttachedSection blockers={blockers} />
      </div>
    )
  }

  it("is told to a screen reader, because it appears after the user acted", async () => {
    render(<Harness refuse={[blocker("b", false)]} />)
    expect(screen.queryByRole("alert")).toBeNull()
    await act(async () => {
      fireEvent.click(screen.getByText("Delete"))
    })
    const alert = screen.getByRole("alert")
    expect(alert.textContent).toMatch(/lost its connection while in tab/)
    expect(alert.querySelector("svg")?.getAttribute("aria-hidden")).toBe("true")
    expect(document.activeElement).toBe(screen.getByText("Cancel"))
  })

  it("is not an alert before anything was sent: nothing is listed", () => {
    render(<AttachedSection blockers={null} />)
    expect(screen.queryByRole("alert")).toBeNull()
  })
})
