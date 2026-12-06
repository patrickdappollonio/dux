// @vitest-environment jsdom
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import type { DuxState } from "@/lib/store"
import type { AgentTabView, SessionView } from "@/lib/types"
import { installBootStubs } from "@/test/bootStubs"
import { expectClosesWhenGone, walkConfirmAnswers } from "@/test/confirmWaits"

const closeForceStopAgent = vi.fn()
// Both arguments, because the FORCE flag is the whole difference between this
// dialog and the polite one beside it.
const killSessionPty = vi.fn()

let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    closeForceStopAgent: () => closeForceStopAgent(),
    killSessionPty: (...args: unknown[]) => killSessionPty(...args),
  }
})

installBootStubs()
const { ConfirmForceStopAgentDialog } = await import(
  "./ConfirmForceStopAgentDialog"
)
const actual = await vi.importActual<typeof import("@/lib/store")>("@/lib/store")

function tab(over: Partial<AgentTabView> & { id: string }): AgentTabView {
  return {
    provider: "claude",
    order: 0,
    working: false,
    needs_attention: false,
    has_output: false,
    has_live_process: true,
    ...over,
  }
}

function session(over: Partial<SessionView> & { id: string }): SessionView {
  return {
    workspace: {
      kind: "managed",
      project_id: "p1",
      branch_name: "feat",
      initial_branch: "feat",
      branch_provenance: "created",
      source_branch: "main",
      worktree_path: "/wt",
    },
    title: null,
    provider: "claude",
    status: "active",
    auto_reopen_enabled: false,
    tabs: [tab({ id: over.id })],
    has_output: false,
    working: false,
    needs_attention: false,
    slot_tab_id: over.id,
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    ...over,
  } as SessionView
}

function seed(over: Partial<DuxState>) {
  mockState = {
    forceStopAgentTarget: null,
    spine: null,
    bootstrap: null,
    ...over,
  } as DuxState
}

beforeEach(() => {
  closeForceStopAgent.mockClear()
  killSessionPty.mockClear()
})

afterEach(cleanup)

describe("ConfirmForceStopAgentDialog", () => {
  it("stays shut with no target", () => {
    seed({ forceStopAgentTarget: null })
    render(<ConfirmForceStopAgentDialog />)
    expect(screen.queryByText("Force stop agent?")).toBeNull()
  })

  it("names the agent and promises no shutdown wait", async () => {
    seed({
      forceStopAgentTarget: "s1",
      spine: { sessions: [session({ id: "s1", title: "fix-auth" })] },
    } as Partial<DuxState>)
    render(<ConfirmForceStopAgentDialog />)

    expect(await screen.findByText("Force stop agent?")).toBeTruthy()
    const body = await screen.findByText(/dux will stop/)
    // The agent's name is a chip, and the chip replaces the quotes.
    expect(within(body).getByText("fix-auth", { selector: "code" })).toBeTruthy()
    expect(body.textContent).toContain("dux will stop fix-auth immediately")
    expect(body.textContent).toContain("immediately, with no shutdown wait")
    expect(body.textContent).toContain("stays in the list as Detached")
    // The polite dialog's promise must not leak into this one.
    expect(body.textContent).not.toContain("wait up to")
  })

  // Refused while somebody else is attached, it stays open naming them and
  // stops only through Force stop anyway, which goes ahead over them.
  it("forces on confirm and closes itself, over who is attached only once they are named", async () => {
    seed({
      forceStopAgentTarget: "s1",
      spine: { sessions: [session({ id: "s1", title: "fix-auth" })] },
    } as Partial<DuxState>)
    killSessionPty.mockResolvedValueOnce({
      kind: "attached",
      blockers: [
        {
          surface: "browser",
          device: "Mozilla/5.0 (X11; Linux x86_64; rv:126.0) Gecko/20100101 Firefox/126.0",
          address: "10.0.0.7",
          verified: false,
          driving: false,
          target: { kind: "tab", id: "s1-slot", agent: "s1" },
          key: "k1",
        },
      ],
    })
    render(<ConfirmForceStopAgentDialog />)

    fireEvent.click(await screen.findByText("Force stop"))
    expect(killSessionPty).toHaveBeenCalledWith("s1", true, null)
    const override = await screen.findByRole("button", {
      name: "Force stop anyway",
    })
    expect(screen.getByText("Firefox on Linux").tagName).toBe("CODE")
    expect(closeForceStopAgent).not.toHaveBeenCalled()

    killSessionPty.mockResolvedValueOnce({ kind: "went" })
    fireEvent.click(override)
    expect(killSessionPty).toHaveBeenLastCalledWith("s1", true, ["k1"])
    await vi.waitFor(() => expect(closeForceStopAgent).toHaveBeenCalled())
  })

  // While the request is out the button holds a spinner; once the server names
  // a device that is driving, the button is withheld and its reason names it.
  it("is busy while the request is out, then names the device that is driving", async () => {
    seed({
      forceStopAgentTarget: "s1",
      spine: { sessions: [session({ id: "s1", title: "fix-auth" })] },
    } as Partial<DuxState>)
    let answer: (blockers: unknown) => void = () => {}
    killSessionPty.mockReturnValueOnce(new Promise((resolve) => (answer = resolve)))
    render(<ConfirmForceStopAgentDialog />)

    fireEvent.click(await screen.findByRole("button", { name: "Force stop" }))
    const button = screen.getByRole("button", { name: "Force stop" })
    expect(button.getAttribute("aria-busy")).toBe("true")

    answer({
      kind: "attached",
      blockers: [
        {
          surface: "browser",
          device: "Mozilla/5.0 (X11; Linux x86_64; rv:126.0) Gecko/20100101 Firefox/126.0",
          address: "10.0.0.7",
          verified: true,
          driving: true,
          target: { kind: "tab", id: "s1-slot", agent: "s1" },
          key: "k1",
        },
      ],
    })
    await waitFor(() => expect(button.getAttribute("aria-busy")).toBeNull())
    expect(button.hasAttribute("disabled")).toBe(true)
    fireEvent.click(button.parentElement!)
    expect(
      (
        await screen.findAllByText(
          "Firefox on Linux is driving this right now. Take it over on this device first.",
        )
      ).length,
    ).toBeGreaterThan(0)
  })

  it("loads while dux answers, stays open with dux's sentence when refused, and closes once it went", async () => {
    seed({
      forceStopAgentTarget: "s1",
      spine: { sessions: [session({ id: "s1", title: "fix-auth" })] },
    } as Partial<DuxState>)
    render(<ConfirmForceStopAgentDialog />)
    await walkConfirmAnswers({ confirm: "Force stop", send: killSessionPty, closed: closeForceStopAgent })
  })

  it("closes when dux answers that the agent no longer exists", async () => {
    seed({
      forceStopAgentTarget: "s1",
      spine: { sessions: [session({ id: "s1", title: "fix-auth" })] },
    } as Partial<DuxState>)
    render(<ConfirmForceStopAgentDialog />)
    await expectClosesWhenGone({
      confirm: "Force stop",
      send: killSessionPty,
      real: actual.killSessionPty,
      route: "/api/v1/sessions/s1/kill",
      subject: "session",
      closed: closeForceStopAgent,
    })
  })

  it("cancels without stopping, and Cancel is the default focus", async () => {
    seed({
      forceStopAgentTarget: "s1",
      spine: { sessions: [session({ id: "s1", title: "fix-auth" })] },
    } as Partial<DuxState>)
    render(<ConfirmForceStopAgentDialog />)

    const cancel = await screen.findByText("Cancel")
    await waitFor(() => expect(document.activeElement).toBe(cancel.closest("button")))
    fireEvent.click(cancel)
    expect(killSessionPty).not.toHaveBeenCalled()
    expect(closeForceStopAgent).toHaveBeenCalled()
  })

  // Target-keyed dialogs close themselves when their entity leaves the live view
  // model, so a concurrent delete cannot leave a dialog pointing at nothing.
  it("closes itself when the agent vanishes from the view model", () => {
    seed({
      forceStopAgentTarget: "s1",
      spine: { sessions: [] },
    } as Partial<DuxState>)
    render(<ConfirmForceStopAgentDialog />)
    expect(screen.queryByText("Force stop agent?")).toBeNull()
    expect(closeForceStopAgent).toHaveBeenCalled()
  })
})
