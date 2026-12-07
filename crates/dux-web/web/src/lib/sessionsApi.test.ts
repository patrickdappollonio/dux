import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import { RecordFailedError } from "./jsonRequest"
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

describe("a session patch", () => {
  function answer(status: number, body: unknown, headers: Record<string, string> = {}) {
    return new Response(JSON.stringify(body), {
      status,
      headers: { "content-type": "application/json", ...headers },
    })
  }

  it("takes a branch rename still running under its record", async () => {
    fetchMock.mockResolvedValueOnce(
      answer(202, { id: "op-1", state: "running", kind: "agent.rename" }, {
        "x-dux-operation": "op-1",
      }),
    )
    await expect(
      sessionsApi.patch("s1", { title: "next", rename_branch: true }),
    ).resolves.toBeDefined()
  })

  it("throws the record's own failure when a branch rename had already failed", async () => {
    fetchMock.mockResolvedValueOnce(
      answer(202, { id: "op-1", state: "failed", kind: "agent.rename", message: "The branch is busy." }, {
        "x-dux-operation": "op-1",
      }),
    )
    const err = await sessionsApi
      .patch("s1", { title: "next", rename_branch: true })
      .catch((e: unknown) => e)
    expect(err).toBeInstanceOf(RecordFailedError)
    expect(err).toMatchObject({ operation: "op-1", message: "The branch is busy." })
  })

  it("reads an unconfigured provider as invalid, naming the provider", async () => {
    fetchMock.mockResolvedValueOnce(
      answer(
        400,
        { error: "invalid", message: "Provider \"nope\" is not configured." },
        { "x-dux-reason": "invalid", "x-dux-field": "provider" },
      ),
    )
    const err = await sessionsApi
      .patch("s1", { provider: "nope" })
      .catch((e: unknown) => e)
    expect(err).toMatchObject({
      status: 400,
      reason: "invalid",
      field: "provider",
      said: "Provider \"nope\" is not configured.",
    })
  })
})
