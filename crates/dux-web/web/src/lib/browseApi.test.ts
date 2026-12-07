import { afterEach, describe, expect, it, vi } from "vitest"

import { browseApi } from "./browseApi"
import { ReplyError } from "./jsonRequest"
import { chip } from "./prose"
import { duxAnswer } from "@/test/duxAnswer"

afterEach(() => {
  vi.unstubAllGlobals()
})

describe("browseApi structured answers", () => {
  it("throws ReplyError with field and chips on GET /browse failures", async () => {
    const tooLong = ["That path is longer than the 4096 character limit. Choose a shorter path and try again."]
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => duxAnswer(400, { "x-dux-reason": "invalid", "x-dux-field": "path" }, tooLong)),
    )
    const err = await browseApi.browse("/x".repeat(3000)).catch((e: unknown) => e)
    expect(err).toBeInstanceOf(ReplyError)
    expect(err).toMatchObject({
      status: 400,
      kind: "wrong",
      reason: "invalid",
      field: "path",
      said: tooLong,
      unsure: false,
    })
  })

  it("throws ReplyError with kind, reason, subject, field, and chips on POST /browse/mkdir failures", async () => {
    const exists = [
      "A file or folder named ",
      chip("drafts"),
      " already exists there. Choose another name and try again.",
    ]
    vi.stubGlobal("fetch", vi.fn(async () => duxAnswer(422, { "x-dux-reason": "refused" }, exists)))
    const existsErr = await browseApi.mkdir("/home/u/notes", "drafts").catch((e: unknown) => e)
    expect(existsErr).toBeInstanceOf(ReplyError)
    expect(existsErr).toMatchObject({
      status: 422,
      kind: "wrong",
      reason: "refused",
      said: exists,
    })

    const gone = [
      "The parent folder ",
      chip("~/notes"),
      " no longer exists. Choose another folder and try again.",
    ]
    vi.stubGlobal(
      "fetch",
      vi.fn(async () =>
        duxAnswer(404, { "x-dux-reason": "unknown", "x-dux-subject": "folder" }, gone),
      ),
    )
    const goneErr = await browseApi.mkdir("/home/u/notes", "drafts").catch((e: unknown) => e)
    expect(goneErr).toMatchObject({
      status: 404,
      kind: "wrong",
      reason: "unknown",
      subject: "folder",
      said: gone,
    })

    const disk = ["dux could not create the folder: permission denied. Check permissions and try again."]
    vi.stubGlobal("fetch", vi.fn(async () => duxAnswer(500, { "x-dux-reason": "failed" }, disk)))
    const diskErr = await browseApi.mkdir("/home/u/notes", "drafts").catch((e: unknown) => e)
    expect(diskErr).toMatchObject({
      status: 500,
      kind: "failed",
      reason: "failed",
      said: disk,
    })

    const badName = [
      chip(".."),
      " is reserved and cannot be used as a folder name. Choose another name and try again.",
    ]
    vi.stubGlobal(
      "fetch",
      vi.fn(async () =>
        duxAnswer(400, { "x-dux-reason": "invalid", "x-dux-field": "name" }, badName),
      ),
    )
    const badNameErr = await browseApi.mkdir("/home/u/notes", "..").catch((e: unknown) => e)
    expect(badNameErr).toMatchObject({
      status: 400,
      kind: "wrong",
      reason: "invalid",
      field: "name",
      said: badName,
    })
  })
})
