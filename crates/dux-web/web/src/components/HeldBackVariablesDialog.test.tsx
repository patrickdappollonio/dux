// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, render, screen } from "@testing-library/react"

import type { DuxState } from "@/lib/store"
import type { SessionView } from "@/lib/types"
import { installBootStubsAndMatchMedia } from "@/test/bootStubs"

let mockState: DuxState
const closeSpy = vi.hoisted(() => vi.fn())
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return { ...actual, useDux: () => mockState, closeHeldBackVariables: closeSpy }
})

installBootStubsAndMatchMedia()
const { HeldBackVariablesDialog } = await import("./HeldBackVariablesDialog")

const tab = (id: string, live: boolean, held?: string[]) => ({
  id,
  provider: "claude",
  order: 0,
  working: false,
  has_output: false,
  has_live_process: live,
  held_back_variables: held,
})

function open(tabs: unknown[]) {
  mockState = {
    heldBackTarget: "s1",
    spine: {
      projects: [],
      sessions: [
        {
          id: "s1",
          title: "fix-auth",
          provider: "claude",
          workspace: { kind: "folder", folder_path: "/tmp/x" },
          tabs,
        } as unknown as SessionView,
      ],
    },
  } as unknown as DuxState
  return render(<HeldBackVariablesDialog />)
}

beforeEach(() => {
  installBootStubsAndMatchMedia()
  closeSpy.mockClear()
})
afterEach(cleanup)

describe("HeldBackVariablesDialog", () => {
  it("names the held-back variables of each running tab and skips a stopped one", () => {
    open([
      tab("t1", true, ["AWS_SECRET_ACCESS_KEY", "OPENAI_API_KEY"]),
      tab("t2", false, ["NEVER_SHOWN"]),
    ])
    expect(screen.getByText("AWS_SECRET_ACCESS_KEY", { selector: "code" })).toBeTruthy()
    expect(screen.getByText("OPENAI_API_KEY", { selector: "code" })).toBeTruthy()
    expect(screen.queryByText("NEVER_SHOWN")).toBeNull()
  })

  it("tells two tabs of one provider apart and names the settings as chips", () => {
    open([
      { ...tab("t1", true, ["AWS_SECRET_ACCESS_KEY"]), created_at_ms: 1 },
      { ...tab("t2", true, []), created_at_ms: 2 },
    ])
    expect(screen.getByText("Claude", { selector: "code" })).toBeTruthy()
    expect(screen.getByText("Claude 2", { selector: "code" })).toBeTruthy()
    for (const name of ["passthrough", "[agent_environment]", "config.toml"]) {
      expect(screen.getByText(name, { selector: "code" })).toBeTruthy()
    }
  })

  it("says so when a running tab lost nothing, and when no tab runs", () => {
    open([tab("t1", true, [])])
    expect(screen.getByText(/Nothing was held back from/)).toBeTruthy()
    cleanup()
    open([tab("t1", false)])
    expect(screen.getByText(/No tab of this agent is running/)).toBeTruthy()
  })

  it("closes when the agent is no longer in the spine", () => {
    mockState = {
      heldBackTarget: "gone",
      spine: { projects: [], sessions: [] },
    } as unknown as DuxState
    render(<HeldBackVariablesDialog />)
    expect(closeSpy).toHaveBeenCalled()
  })
})
