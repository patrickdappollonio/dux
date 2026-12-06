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
