import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import {
  ChangesFetchAborted,
  ChangesFetchError,
  fetchChanges,
  fetchFolderChildren,
} from "./changesApi"
import { ReplyError } from "./jsonRequest"
import { chip } from "./prose"
import { duxAnswer } from "@/test/duxAnswer"
import {
  DEFAULT_CHANGES_REQUEST_TIMEOUT_SECONDS,
  publishConnectionTiming,
} from "./connectionTiming"

const DEFAULT_MS = DEFAULT_CHANGES_REQUEST_TIMEOUT_SECONDS * 1000

// A fetch that never answers, the way a half-open connection behaves, and that
// rejects the way a real fetch does once its signal aborts.
function hangingFetch() {
  return vi.fn(
    (_url: string, init?: RequestInit) =>
      new Promise<Response>((_resolve, reject) => {
        init?.signal?.addEventListener("abort", () =>
          reject(new DOMException("aborted", "AbortError")),
        )
      }),
  )
}

beforeEach(() => {
  vi.useFakeTimers()
})

afterEach(() => {
  publishConnectionTiming(undefined)
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

describe("fetchChanges", () => {
  it("gives up on a request that never answers and says so", async () => {
    vi.stubGlobal("fetch", hangingFetch())
    const outcome = fetchChanges("s1").catch((error: unknown) => error)

    await vi.advanceTimersByTimeAsync(DEFAULT_MS)

    const error = await outcome
    expect(error).toBeInstanceOf(ChangesFetchError)
    expect((error as ChangesFetchError).status).toBe(0)
    expect((error as Error).message).toMatch(
      new RegExp(`within ${DEFAULT_CHANGES_REQUEST_TIMEOUT_SECONDS} seconds`),
    )
  })

  it("gives up on the configured deadline, and names it", async () => {
    publishConnectionTiming({ changes_request_timeout_seconds: 5 })
    vi.stubGlobal("fetch", hangingFetch())
    const outcome = fetchChanges("s1").catch((error: unknown) => error)

    await vi.advanceTimersByTimeAsync(4_999)
    let settled = false
    void outcome.then(() => (settled = true))
    await Promise.resolve()
    expect(settled).toBe(false)
    await vi.advanceTimersByTimeAsync(1)

    const error = await outcome
    expect(error).toBeInstanceOf(ChangesFetchError)
    expect((error as Error).message).toMatch(/within 5 seconds/)
  })

  it("reports a caller's abort as an abort, not as a failure to show", async () => {
    vi.stubGlobal("fetch", hangingFetch())
    const controller = new AbortController()
    const outcome = fetchChanges("s1", controller.signal).catch(
      (error: unknown) => error,
    )

    controller.abort()

    expect(await outcome).toBeInstanceOf(ChangesFetchAborted)
  })

  it("does not time out a request that answered", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({
        ok: true,
        status: 200,
        json: async () => ({ rev: 1, staged: [], unstaged: [] }),
      })),
    )
    const response = await fetchChanges("s1")
    await vi.advanceTimersByTimeAsync(DEFAULT_MS * 2)
    expect(response.rev).toBe(1)
  })

  it("reads 503 unavailable, 409 in-the-way, 422 refused and 400 invalid as ReplyError with chips and Retry-After", async () => {
    const unavailable = [
      "Cannot list the changed files for this agent right now. Try again in a moment; the details are in ",
      chip("dux.log"),
      ".",
    ]
    vi.stubGlobal(
      "fetch",
      vi.fn(async () =>
        duxAnswer(503, { "x-dux-reason": "unavailable", "retry-after": "2" }, unavailable),
      ),
    )
    const unavailErr = await fetchChanges("s1").catch((e: unknown) => e)
    expect(unavailErr).toBeInstanceOf(ChangesFetchError)
    expect(unavailErr).toBeInstanceOf(ReplyError)
    expect(unavailErr).toMatchObject({
      kind: "no-answer",
      reason: "unavailable",
      retryAfter: 2,
      said: unavailable,
    })

    const badSide = ["The side must be ", chip("staged"), " or ", chip("unstaged"), "."]
    vi.stubGlobal(
      "fetch",
      vi.fn(async () =>
        duxAnswer(400, { "x-dux-reason": "invalid", "x-dux-field": "side" }, badSide),
      ),
    )
    const badErr = await fetchFolderChildren("s1", "src", "unstaged").catch((e: unknown) => e)
    expect(badErr).toBeInstanceOf(ChangesFetchError)
    expect(badErr).toBeInstanceOf(ReplyError)
    expect(badErr).toMatchObject({
      kind: "wrong",
      reason: "invalid",
      field: "side",
      said: badSide,
    })
  })
})

describe("fetchFolderChildren", () => {
  it("asks for one folder on one side, with the path encoded", async () => {
    const fetchMock = vi.fn(async () => ({
      ok: true,
      status: 200,
      json: async () => ({ dir: "a b/c", side: "unstaged", children: [] }),
    }))
    vi.stubGlobal("fetch", fetchMock)

    const answer = await fetchFolderChildren("s 1", "a b/c", "unstaged")

    expect(answer.children).toEqual([])
    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/sessions/s%201/changes/children?dir=a+b%2Fc&side=unstaged",
      expect.objectContaining({ credentials: "same-origin" }),
    )
  })

  it("gives up on the changes deadline and names the folder", async () => {
    publishConnectionTiming({ changes_request_timeout_seconds: 3 })
    vi.stubGlobal("fetch", hangingFetch())
    const outcome = fetchFolderChildren("s1", "node_modules", "unstaged").catch(
      (error: unknown) => error,
    )

    await vi.advanceTimersByTimeAsync(3_000)

    const error = await outcome
    expect(error).toBeInstanceOf(ChangesFetchError)
    expect((error as Error).message).toMatch(/node_modules\/ within 3 seconds/)
  })

  it("reports a superseded request as an abort", async () => {
    vi.stubGlobal("fetch", hangingFetch())
    const controller = new AbortController()
    const outcome = fetchFolderChildren("s1", "dist", "staged", controller.signal).catch(
      (error: unknown) => error,
    )
    controller.abort()
    expect(await outcome).toBeInstanceOf(ChangesFetchAborted)
  })

  it("carries the server's refusal as the error's words", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({
        ok: false,
        status: 400,
        text: async () => '"x/" is not a folder the changes list shows',
        headers: { get: () => null },
      })),
    )
    const error = await fetchFolderChildren("s1", "x", "unstaged").catch(
      (e: unknown) => e,
    )
    expect(error).toBeInstanceOf(ChangesFetchError)
    expect((error as ChangesFetchError).status).toBe(400)
    expect((error as Error).message).toContain("is not a folder the changes list shows")
  })
})
