import { describe, expect, it } from "vitest"

import { AttachedReplyError, ReplyError, answerRead, errorNotice } from "./jsonRequest"
import { chip } from "./prose"

describe("the one error-to-notice helper", () => {
  it("keeps dux's sentence with its names as chips", () => {
    const said = ["The tab ", chip("b2"), " is not there."]
    const error = new ReplyError("The tab b2 is not there.", 404, {
      ...answerRead(null),
      kind: "wrong",
      reason: "unknown",
      subject: "tab",
      said,
    })
    expect(errorNotice(error, "Could not stop the tab.")).toBe(said)
  })

  it("keeps an attached refusal's sentence too", () => {
    const said = ["Firefox is attached to ", chip("b2"), "."]
    const error = new AttachedReplyError([], said)
    expect(errorNotice(error, "Could not stop the tab.")).toBe(said)
  })

  it("falls back to the error's message and then to the caller's words", () => {
    expect(errorNotice(new Error("the disk went away"), "Could not save.")).toBe(
      "the disk went away",
    )
    expect(errorNotice(new Error("   "), "Could not save.")).toBe("Could not save.")
    expect(errorNotice("not an error", "Could not save.")).toBe("Could not save.")
  })
})
