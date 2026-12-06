import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import { sessionsApi } from "./sessionsApi"

// These are POSTs, so whether a request reads or changes is what the module
// tells the reader; it decides what an unknown end means.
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

describe("the pull request lookups", () => {
  it("send resolving a pull request reference as a read", async () => {
    await sessionsApi.resolvePullRequest("#12")
    expect(sentAsChange()).toEqual([false])
  })

  it("send checking a clone destination as a read", async () => {
    await sessionsApi.checkCloneDestination({
      path: "/tmp/clone",
      host: "github.com",
      owner_repo: "o/r",
      number: 12,
      head_branch: "feat",
    })
    expect(sentAsChange()).toEqual([false])
  })

  it("send a create as a change", async () => {
    await sessionsApi.create({ kind: "new", project_id: "p1" })
    expect(sentAsChange()).toEqual([true])
  })
})
