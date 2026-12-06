import { afterEach, describe, expect, it, vi } from "vitest"

import { AttachedError } from "./attached"
import { git } from "./git"
import { projectsApi } from "./projectsApi"
import { chip } from "./prose"
import { sessionsApi } from "./sessionsApi"
import { tabsApi } from "./tabsApi"
import { terminalsApi } from "./terminalsApi"
import { duxAnswer } from "@/test/duxAnswer"

afterEach(() => {
  vi.unstubAllGlobals()
})

// Each API module's failed request, as its callers send it.
const requests = [
  ["tabsApi.stop", () => tabsApi.stop("s1", "b2")],
  ["tabsApi.remove", () => tabsApi.remove("s1", "b2")],
  ["terminalsApi.remove", () => terminalsApi.remove("s1", "t1")],
  ["terminalsApi.removeRow", () => terminalsApi.removeRow("trow-1")],
  ["git.discard", () => git.discard("s1", "a.txt", { kind: "file" })],
  ["sessionsApi.kill", () => sessionsApi.kill("s1", false)],
  ["projectsApi.checkoutDefault", () => projectsApi.checkoutDefault("p1")],
] as const

function answering(reply: () => Response) {
  vi.stubGlobal("fetch", vi.fn(async () => reply()))
}

async function failure(request: () => Promise<unknown>): Promise<unknown> {
  return request().then(
    () => {
      throw new Error("the request went through")
    },
    (e: unknown) => e,
  )
}

describe("an API module's error carries what the reader read", () => {
  it.each(requests)("%s keeps the reason, the subject, what was done and not tried, and dux's sentence with its names", async (_, request) => {
    const sentence = ["The tab ", chip("b2"), " is not there."]
    answering(() =>
      duxAnswer(
        404,
        {
          "x-dux-reason": "unknown",
          "x-dux-subject": "tab",
          "x-dux-not-tried": "close",
        },
        sentence,
      ),
    )
    expect(await failure(request)).toMatchObject({
      status: 404,
      reason: "unknown",
      subject: "tab",
      stopped: { field: null, done: [], notTried: ["close"] },
      said: sentence,
      unsure: false,
    })
  })

  it.each(requests)("%s says dux gave no sentence when the reply carried none", async (_, request) => {
    answering(() => new Response("", { status: 400 }))
    expect(await failure(request)).toMatchObject({ status: 400, said: null, unsure: false })
  })

  it.each(requests)("%s says it is unknown whether the change was made when dux did not answer", async (_, request) => {
    answering(() => duxAnswer(503, { "x-dux-reason": "no-answer" }, ["dux stopped answering."]))
    expect(await failure(request)).toMatchObject({
      reason: "no-answer",
      said: ["dux stopped answering."],
      unsure: true,
    })
  })

  it("keeps dux's sentence on an attached refusal", async () => {
    const sentence = ["Firefox is attached to ", chip("b2"), "."]
    answering(
      () =>
        new Response(
          JSON.stringify({
            error: "attached",
            message: "Firefox is attached to b2.",
            segments: sentence,
            blockers: [
              {
                surface: "browser",
                device: null,
                address: null,
                verified: false,
                driving: false,
                target: { kind: "tab", id: "b2", agent: "s1" },
                key: "k1",
              },
            ],
          }),
          {
            status: 409,
            headers: { "content-type": "application/json", "x-dux-reason": "attached" },
          },
        ),
    )
    const error = await failure(() => tabsApi.stop("s1", "b2"))
    expect(error).toBeInstanceOf(AttachedError)
    expect(error).toMatchObject({ said: sentence })
  })
})
