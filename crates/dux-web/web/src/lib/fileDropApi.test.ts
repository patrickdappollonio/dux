import { afterEach, describe, expect, it, vi } from "vitest"

import { FileDropApiError, stopsDropBatch, uploadDroppedFile } from "./fileDropApi"
import { ReplyError, answerRead } from "./jsonRequest"
import { chip } from "./prose"
import { duxAnswer } from "@/test/duxAnswer"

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

  it("carries kind, reason, subject, field, and prose chips on FileDropApiError", async () => {
    const switchedOff = [
      "File drop is switched off on this server. Set ",
      chip("[server] file_drop_max_bytes"),
      " in ",
      chip("config.toml"),
      " to a size in bytes and restart to turn it back on.",
    ]
    vi.stubGlobal("fetch", vi.fn(async () => duxAnswer(422, { "x-dux-reason": "refused" }, switchedOff)))
    const refusedErr = await uploadDroppedFile(new File(["x"], "a.txt"), target).catch((e: unknown) => e)
    expect(refusedErr).toBeInstanceOf(FileDropApiError)
    expect(refusedErr).toBeInstanceOf(ReplyError)
    expect(refusedErr).toMatchObject({
      status: 422,
      kind: "wrong",
      reason: "refused",
      said: switchedOff,
    })

    vi.stubGlobal(
      "fetch",
      vi.fn(async () =>
        duxAnswer(
          503,
          { "x-dux-reason": "at-capacity", "retry-after": "2" },
          ["The server is already handling as many dropped files as it allows at once. Try the drop again shortly."],
        ),
      ),
    )
    const busyErr = await uploadDroppedFile(new File(["x"], "a.txt"), target).catch((e: unknown) => e)
    expect(busyErr).toBeInstanceOf(ReplyError)
    expect(busyErr).toMatchObject({
      status: 503,
      kind: "no-answer",
      reason: "at-capacity",
      unsure: false,
    })

    vi.stubGlobal(
      "fetch",
      vi.fn(
        async () =>
          new Response(
            "Another device is driving this terminal, so the path could not be pasted. Take over input and drop the file again.",
            { status: 423, headers: { "x-dux-reason": "driven" } },
          ),
      ),
    )
    const drivenErr = await uploadDroppedFile(new File(["x"], "a.txt"), target).catch((e: unknown) => e)
    expect(drivenErr).toMatchObject({
      status: 423,
      kind: "driven",
      reason: "driven",
      said: "Another device is driving this terminal, so the path could not be pasted. Take over input and drop the file again.",
    })
  })
})

describe("stopsDropBatch", () => {
  it("stops only for another device driving the terminal or an unknown terminal", () => {
    expect(
      stopsDropBatch(
        new FileDropApiError("held", 423, "driven", {
          ...answerRead(null),
          kind: "driven",
          reason: "driven",
          said: "held",
        }),
      ),
    ).toBe(true)
    expect(
      stopsDropBatch(
        new FileDropApiError("gone", 404, "unknown", {
          ...answerRead(null),
          kind: "wrong",
          reason: "unknown",
          subject: "terminal",
          said: "gone",
        }),
      ),
    ).toBe(true)

    const perFileCases: unknown[] = [
      new FileDropApiError("missing folder", 404, "unknown", {
        ...answerRead(null),
        kind: "wrong",
        reason: "unknown",
        subject: "folder",
        said: "missing folder",
      }),
      new FileDropApiError("unknown with no subject", 404, "unknown"),
      new FileDropApiError("no free name", 422, "refused"),
      new FileDropApiError("switched off", 422, "refused"),
      new FileDropApiError("cut short", 400, "invalid"),
      new FileDropApiError("bad name", 422, "invalid", {
        ...answerRead(null),
        kind: "wrong",
        reason: "invalid",
        field: "filename",
      }),
      new FileDropApiError("busy", 503, "at-capacity"),
      new FileDropApiError("could not reach the server", 0, "network"),
      new FileDropApiError("timed out", 0, "timeout"),
      new FileDropApiError("disk full", 500, "failed"),
      new FileDropApiError("too large", 413, "too-large"),
      new Error("unexpected"),
    ]
    for (const err of perFileCases) {
      expect(stopsDropBatch(err)).toBe(false)
    }
  })
})
