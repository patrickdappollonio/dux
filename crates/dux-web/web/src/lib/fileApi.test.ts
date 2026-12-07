import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import { agentRoot } from "@/lib/editorRoot"
import { ReplyError } from "./jsonRequest"
import { chip } from "./prose"
import { duxAnswer } from "@/test/duxAnswer"
import {
  FileApiError,
  FileConflictError,
  FileUnmappableError,
  fileApi,
  isEntryGoneError,
} from "./fileApi"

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

  it("turns a lost network into dux's own words rather than the browser's", async () => {
    fetchMock.mockRejectedValueOnce(new TypeError("Failed to fetch"))
    await expect(fileApi.list(root)).rejects.toMatchObject({
      name: "FileApiError",
      message: "Could not reach the server.",
      status: 0,
    })
  })
})

describe("fileApi structured answers", () => {
  it("carries kind, reason, subject, field, and prose chips on FileApiError", async () => {
    const gone = [chip("src/missing.ts"), " is not in this folder; it may have been removed or moved."]
    fetchMock.mockResolvedValueOnce(
      duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "file" }, gone),
    )
    const readErr = await fileApi.read(root, "src/missing.ts").catch((e: unknown) => e)
    expect(readErr).toBeInstanceOf(FileApiError)
    expect(readErr).toBeInstanceOf(ReplyError)
    expect(readErr).toMatchObject({
      status: 404,
      kind: "wrong",
      reason: "unknown",
      subject: "file",
      field: null,
      said: gone,
      unsure: false,
    })
    expect(isEntryGoneError(readErr)).toBe(true)

    const diskErr = ["dux could not save the file. Try again; if it keeps happening, dux's log has the details."]
    fetchMock.mockResolvedValueOnce(duxAnswer(500, { "x-dux-reason": "failed" }, diskErr))
    const saveErr = await fileApi.write(root, "a.txt", "x").catch((e: unknown) => e)
    expect(saveErr).toBeInstanceOf(ReplyError)
    expect(saveErr).toMatchObject({
      status: 500,
      kind: "failed",
      reason: "failed",
      said: diskErr,
    })

    const badPath = [chip("../etc"), " leaves this folder, so dux did not open or change it."]
    fetchMock.mockResolvedValueOnce(
      duxAnswer(400, { "x-dux-reason": "invalid", "x-dux-field": "to" }, badPath),
    )
    const renameErr = await fileApi.rename(root, "a.txt", "../etc").catch((e: unknown) => e)
    expect(renameErr).toBeInstanceOf(ReplyError)
    expect(renameErr).toMatchObject({
      status: 400,
      kind: "wrong",
      reason: "invalid",
      field: "to",
      said: badPath,
    })
  })

  it("recognises gone only from unknown with subject file or folder, never from status 404 alone", async () => {
    fetchMock.mockResolvedValueOnce(
      duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "folder" }, [
        chip("src"),
        " does not exist.",
      ]),
    )
    const missingFolder = await fileApi.tree(root, "src").catch((e: unknown) => e)
    expect(isEntryGoneError(missingFolder)).toBe(true)

    fetchMock.mockResolvedValueOnce(
      duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "session" }, [
        "No agent ",
        chip("s1"),
        ".",
      ]),
    )
    const missingSession = await fileApi.info(root, "a.txt").catch((e: unknown) => e)
    expect(isEntryGoneError(missingSession)).toBe(false)

    fetchMock.mockResolvedValueOnce(new Response("not found", { status: 404 }))
    const bare404 = await fileApi.info(root, "a.txt").catch((e: unknown) => e)
    expect(isEntryGoneError(bare404)).toBe(false)
  })

  it("reads a save conflict only from reason changed, subject file, and nested conflict data", async () => {
    const sentence = [
      chip("a.txt"),
      " changed on disk after you opened it; nothing was written. Reload it or overwrite it.",
    ]
    fetchMock.mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          error: "changed",
          message:
            "a.txt changed on disk after you opened it; nothing was written. Reload it or overwrite it.",
          segments: sentence,
          conflict: { modified: "2026-02-02T00:00:00+00:00", size: 9, deleted: false },
        }),
        {
          status: 409,
          headers: {
            "content-type": "application/json",
            "x-dux-reason": "changed",
            "x-dux-subject": "file",
          },
        },
      ),
    )
    const conflict = await fileApi.write(root, "a.txt", "x").catch((e: unknown) => e)
    expect(conflict).toBeInstanceOf(FileConflictError)
    expect(conflict).toMatchObject({
      status: 409,
      kind: "try-again",
      reason: "changed",
      subject: "file",
      said: sentence,
      modified: "2026-02-02T00:00:00+00:00",
      size: 9,
      deleted: false,
    })

    fetchMock.mockResolvedValueOnce(
      new Response(
        JSON.stringify({ modified: "2026-02-02T00:00:00+00:00", size: 9, deleted: false }),
        { status: 409, headers: { "content-type": "application/json" } },
      ),
    )
    const legacyFlat = await fileApi.write(root, "a.txt", "x").catch((e: unknown) => e)
    expect(legacyFlat).toBeInstanceOf(FileApiError)
    expect(legacyFlat).not.toBeInstanceOf(FileConflictError)

    fetchMock.mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          error: "in-the-way",
          message: "Another action holds this folder.",
          conflict: { modified: null, size: null, deleted: false },
        }),
        {
          status: 409,
          headers: { "content-type": "application/json", "x-dux-reason": "in-the-way" },
        },
      ),
    )
    const inTheWay = await fileApi.write(root, "a.txt", "x").catch((e: unknown) => e)
    expect(inTheWay).toBeInstanceOf(FileApiError)
    expect(inTheWay).not.toBeInstanceOf(FileConflictError)
    expect(inTheWay).toMatchObject({ kind: "try-again", reason: "in-the-way" })
  })

  it("reads an unmappable refusal with its position and prose chips", async () => {
    const sentence = [
      chip("a.txt"),
      " holds ",
      chip("€"),
      " at line 2, column 3, which ",
      chip("windows-1252"),
      " cannot encode.",
    ]
    fetchMock.mockResolvedValueOnce(
      new Response(
        JSON.stringify({
          error: "unmappable",
          message: "a.txt holds € at line 2, column 3, which windows-1252 cannot encode.",
          segments: sentence,
          character: "€",
          line: 2,
          column: 3,
          encoding: "windows-1252",
        }),
        {
          status: 422,
          headers: { "content-type": "application/json", "x-dux-reason": "unmappable" },
        },
      ),
    )
    const err = await fileApi.write(root, "a.txt", "€").catch((e: unknown) => e)
    expect(err).toBeInstanceOf(FileUnmappableError)
    expect(err).toBeInstanceOf(ReplyError)
    expect(err).toMatchObject({
      status: 422,
      kind: "wrong",
      reason: "unmappable",
      said: sentence,
      character: "€",
      line: 2,
      column: 3,
      encoding: "windows-1252",
    })
  })
})
