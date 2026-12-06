import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import { agentRoot } from "@/lib/editorRoot"
import { fileApi } from "./fileApi"

// Every file route is a POST, so whether a request reads or changes is what
// the module tells the reader; it decides what an unknown end means.
vi.mock("./reply", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./reply")>()
  return { ...actual, send: vi.fn(actual.send) }
})

const { send } = await import("./reply")

const fetchMock = vi.fn(
  async () =>
    new Response(JSON.stringify({}), {
      status: 200,
      headers: { "content-type": "application/json" },
    }),
)

beforeEach(() => {
  vi.stubGlobal("fetch", fetchMock)
})

afterEach(() => {
  vi.unstubAllGlobals()
  vi.clearAllMocks()
})

function sentAsChange(): boolean[] {
  return vi.mocked(send).mock.calls.map(([, , options]) => options.change)
}

const root = agentRoot("s1")

describe("the file requests that only look", () => {
  it.each([
    ["opening a file", () => fileApi.read(root, "a.txt")],
    ["listing the files", () => fileApi.list(root)],
    ["listing a folder", () => fileApi.tree(root, "")],
    ["comparing a file with HEAD", () => fileApi.diff(root, "a.txt")],
    ["inspecting a file", () => fileApi.info(root, "a.txt")],
  ] as const)("send %s as a read", async (_what, request) => {
    await request()
    expect(sentAsChange()).toEqual([false])
  })

  it("send a save as a change", async () => {
    await fileApi.write(root, "a.txt", "x")
    expect(sentAsChange()).toEqual([true])
  })
})
