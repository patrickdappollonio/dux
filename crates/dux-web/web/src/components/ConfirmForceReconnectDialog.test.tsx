// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"

import type { DuxState } from "@/lib/store"
import { installBootStubs } from "@/test/bootStubs"
import { expectClosesWhenGone, walkConfirmAnswers } from "@/test/confirmWaits"

let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    reconnectSession: vi.fn(),
    closeForceReconnect: vi.fn(),
  }
})

installBootStubs()
const { ConfirmForceReconnectDialog } = await import(
  "./ConfirmForceReconnectDialog"
)
const store = await import("@/lib/store")
const actual = await vi.importActual<typeof import("@/lib/store")>("@/lib/store")
const reconnectSession = vi.mocked(store.reconnectSession)
const closeForceReconnect = vi.mocked(store.closeForceReconnect)

function seed(target: string | null, sessions: unknown[]) {
  mockState = {
    forceReconnectTarget: target,
    spine: { sessions },
  } as unknown as DuxState
}

const session = {
  id: "s1",
  title: "quacky-mallard",
  workspace: { kind: "managed", project_id: "p1", branch_name: "dux/s1", initial_branch: "dux/s1", branch_provenance: "created", source_branch: "main", worktree_path: "/wt/s1" },
}

beforeEach(() => {
  installBootStubs()
  reconnectSession.mockClear()
  closeForceReconnect.mockClear()
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe("ConfirmForceReconnectDialog", () => {
  it("asks for confirmation before force-recreating, naming the agent", () => {
    seed("s1", [session])
    render(<ConfirmForceReconnectDialog />)
    // The agent name is the shared chip (which wraps a long name instead of
    // widening the dialog), so match on the whole title element.
    expect(
      screen.getByText(
        (_, el) =>
          el?.getAttribute("data-slot") === "dialog-title" &&
          el.textContent === "Force recreate quacky-mallard?",
      ),
    ).toBeTruthy()
    expect(screen.getByText("quacky-mallard", { selector: "code" })).toBeTruthy()
    expect(
      screen.getByText(/start a fresh session instead of continuing/),
    ).toBeTruthy()
    expect(reconnectSession).not.toHaveBeenCalled()
  })

  // Refused while somebody else is attached, it stays open naming them and
  // recreates only through Force recreate anyway, over exactly who it showed.
  it("force-reconnects (fresh) and closes only on confirm, over who is attached only once they are named", async () => {
    seed("s1", [{ ...session, tabs: [{ id: "s1-slot", provider: "claude" }] }])
    reconnectSession.mockResolvedValueOnce({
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
      message: "Somebody is attached.",
    })
    render(<ConfirmForceReconnectDialog />)
    fireEvent.click(screen.getByText("Force recreate"))
    expect(reconnectSession).toHaveBeenCalledWith("s1", true, null)
    const override = await screen.findByRole("button", {
      name: "Force recreate anyway",
    })
    expect(screen.getByText("Firefox on Linux").tagName).toBe("CODE")
    expect(closeForceReconnect).not.toHaveBeenCalled()

    reconnectSession.mockResolvedValueOnce({ kind: "went" })
    fireEvent.click(override)
    expect(reconnectSession).toHaveBeenLastCalledWith("s1", true, ["k1"])
    await vi.waitFor(() => expect(closeForceReconnect).toHaveBeenCalled())
  })

  it("loads while dux answers, stays open with dux's sentence when refused, and closes once it went", async () => {
    seed("s1", [session])
    render(<ConfirmForceReconnectDialog />)
    await walkConfirmAnswers({ confirm: "Force recreate", send: reconnectSession, closed: closeForceReconnect })
  })

  it("closes when dux answers that the agent no longer exists", async () => {
    seed("s1", [session])
    render(<ConfirmForceReconnectDialog />)
    await expectClosesWhenGone({
      confirm: "Force recreate",
      send: reconnectSession,
      real: actual.reconnectSession,
      route: "/api/v1/sessions/s1/reconnect",
      subject: "session",
      closed: closeForceReconnect,
    })
  })

  it("cancel closes without reconnecting", () => {
    seed("s1", [session])
    render(<ConfirmForceReconnectDialog />)
    fireEvent.click(screen.getByText("Cancel"))
    expect(reconnectSession).not.toHaveBeenCalled()
    expect(closeForceReconnect).toHaveBeenCalled()
  })

  it("closes itself when the target agent vanishes from the ViewModel", () => {
    seed("s1", [])
    render(<ConfirmForceReconnectDialog />)
    expect(screen.queryByText(/Force recreate/)).toBeNull()
    expect(closeForceReconnect).toHaveBeenCalled()
  })
})
