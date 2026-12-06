import { afterEach, describe, expect, it, vi } from "vitest"

import { FileDropApiError, uploadDroppedFile } from "./fileDropApi"

const target = { pty: "p1", row: "agent:s1", conn: null }

afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

describe("uploadDroppedFile", () => {
  it("throws the sentence of a refusal that names its reason, with its status", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(
        async () =>
          new Response(
            JSON.stringify({ error: "too-large", message: "The file is over the 1 MiB limit." }),
            { status: 413, headers: { "x-dux-reason": "too-large" } },
          ),
      ),
    )
    const err = await uploadDroppedFile(new File(["x"], "a.txt"), target).catch((e: unknown) => e)
    expect(err).toBeInstanceOf(FileDropApiError)
    expect(err).toMatchObject({ status: 413, message: "The file is over the 1 MiB limit." })
  })

  it.each([
    [400, {}],
    [423, {}],
    [429, {}],
    [500, {}],
    [400, { "x-dux-failure": "refused" }],
    [422, { "x-dux-reason": "refused" }],
  ])("says the server refused the upload for an empty %i with %j", async (status, headers) => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response(null, { status, headers })))
    const err = await uploadDroppedFile(new File(["x"], "a.txt"), target).catch((e: unknown) => e)
    expect(err).toBeInstanceOf(FileDropApiError)
    expect(err).toMatchObject({
      status,
      message: `the server refused the upload (${String(status)})`,
    })
  })

  it("waits for an upload as long as it takes", async () => {
    vi.useFakeTimers()
    vi.stubGlobal(
      "fetch",
      vi.fn(
        (_path: string, init: RequestInit) =>
          new Promise<Response>((_resolve, reject) => {
            init.signal?.addEventListener("abort", () => {
              reject(new DOMException("aborted", "AbortError"))
            })
          }),
      ),
    )
    let settled = false
    void uploadDroppedFile(new File(["x"], "a.txt"), target).finally(() => {
      settled = true
    })
    await vi.advanceTimersByTimeAsync(600_000)
    expect(settled).toBe(false)
  })
})
