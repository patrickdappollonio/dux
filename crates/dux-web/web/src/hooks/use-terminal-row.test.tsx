// @vitest-environment jsdom
import { renderHook } from "@testing-library/react"
import { describe, expect, it, vi } from "vitest"

import type { DuxState } from "@/lib/store"
import { installBootStubs } from "@/test/bootStubs"

let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return { ...actual, useDux: () => mockState }
})

installBootStubs()
const { useTerminalRow } = await import("./use-terminal-row")

const owner = { kind: "standalone", cwd_label: "~" } as const

describe("useTerminalRow", () => {
  it("gives a closing tab's row with its closing tabs, and never takes one for a tab not listed yet", () => {
    mockState = {
      pendingRowTabOrder: {},
      spine: {
        terminals: [
          { id: "a", owner, label: "a", sort_order: 0, row: { id: "trow-1", tab_index: 0, tab_count: 1 } },
        ],
        closing_terminals: [
          { id: "b", owner, label: "b", sort_order: 1, created_at: "", updated_at: "", foreground_cmd: null, row: { id: "trow-1", open_tabs_before: 1 } },
        ],
      },
    } as unknown as DuxState
    const { result } = renderHook(() => useTerminalRow("b"))
    expect(result.current?.rowId).toBe("trow-1")
    expect(result.current?.tabs.map((t) => t.id)).toEqual(["a"])
    expect(result.current?.closing.map((t) => t.id)).toEqual(["b"])
    expect(result.current?.unlisted).toBeNull()
  })
})
