import { readFileSync } from "node:fs"
import { fileURLToPath } from "node:url"

import { afterEach, describe, expect, it, vi } from "vitest"

import {
  REASON_KINDS,
  SUBJECTS,
  isUnansweredReason,
  readReply,
  send,
} from "./reply"

interface FixtureReason {
  token: string
  status: number
  kind: string
}

const fixture = JSON.parse(
  readFileSync(
    fileURLToPath(
      new URL("../../../../dux-core/tests/fixtures/answer_reasons.json", import.meta.url),
    ),
    "utf8",
  ),
) as { reasons: FixtureReason[]; subjects: string[] }

const KINDS = ["done", "running", "partly-done", "try-again", "wrong", "driven", "failed", "no-answer", "auth"]

function reply(status: number, body: string | null, headers: Record<string, string> = {}) {
  return new Response(body, { status, headers })
}

function json(status: number, body: unknown, headers: Record<string, string> = {}) {
  return reply(status, JSON.stringify(body), { "content-type": "application/json", ...headers })
}

const change = { change: true }
const read = { change: false }

afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

describe("the reasons fixture", () => {
  it("names exactly the reasons the reader knows", () => {
    expect(fixture.reasons.map((r) => r.token).sort()).toEqual(Object.keys(REASON_KINDS).sort())
  })

  it("names only kinds the reader has", () => {
    for (const reason of fixture.reasons) expect(KINDS).toContain(reason.kind)
  })

  it("names exactly the subjects the reader knows", () => {
    expect([...fixture.subjects].sort()).toEqual([...SUBJECTS].sort())
  })

  it.each(fixture.reasons)("reads $token as $kind", async ({ token, status, kind }) => {
    const resp =
      token === "driven"
        ? reply(status, "Another device drives this row.", { "x-dux-reason": token })
        : json(status, { error: token, message: "Said." }, { "x-dux-reason": token })
    const outcome = await readReply(resp, change)
    expect(outcome.kind).toBe(kind)
    expect(outcome.reason).toBe(token)
  })
})

describe("an answer that names its reason", () => {
  it("carries the envelope's sentence, its names, and the headers beside it", async () => {
    const outcome = await readReply(
      json(
        404,
        {
          error: "unknown",
          message: "There is no agent a1.",
          segments: ["There is no agent ", { name: "a1", quoted: false }, "."],
        },
        { "x-dux-reason": "unknown", "x-dux-subject": "session", "x-dux-field": "id" },
      ),
      change,
    )
    expect(outcome).toMatchObject({
      kind: "wrong",
      reason: "unknown",
      subject: "session",
      field: "id",
      message: "There is no agent a1.",
      prose: ["There is no agent ", { name: "a1", quoted: false }, "."],
    })
  })

  it("reads a 423's plain sentence as the message", async () => {
    const outcome = await readReply(
      reply(423, "Another device drives this row.", { "x-dux-reason": "driven" }),
      change,
    )
    expect(outcome).toMatchObject({ kind: "driven", message: "Another device drives this row." })
  })

  it("reads any answer with fields already done as partly done, whatever its reason", async () => {
    const outcome = await readReply(
      json(
        409,
        { error: "in-the-way", message: "Busy." },
        {
          "x-dux-reason": "in-the-way",
          "x-dux-field": "provider",
          "x-dux-done": "title",
          "x-dux-not-tried": "auto_reopen",
          "x-dux-operation": "op-7",
          "retry-after": "2",
        },
      ),
      change,
    )
    expect(outcome).toMatchObject({
      kind: "partly-done",
      reason: "in-the-way",
      stopped: { field: "provider", done: ["title"], notTried: ["auto_reopen"] },
      operation: "op-7",
      retryAfter: 2,
    })
  })

  it("tells the engine stopping answering from a request it never got", async () => {
    const lost = await readReply(
      json(503, { error: "no-answer", message: "x" }, { "x-dux-reason": "no-answer" }),
      change,
    )
    const notSent = await readReply(
      json(503, { error: "not-sent", message: "x" }, { "x-dux-reason": "not-sent" }),
      change,
    )
    expect(lost).toMatchObject({ kind: "no-answer", changed: "unknown" })
    expect(notSent).toMatchObject({ kind: "no-answer", changed: "no" })
  })
})

describe("an answer with no reason", () => {
  it("reads a 502 as no answer, unknown for a change and not changed for a read", async () => {
    const asChange = await readReply(reply(502, "<html>Bad gateway</html>"), change)
    const asRead = await readReply(reply(502, ""), read)
    expect(asChange).toMatchObject({ kind: "no-answer", reason: null, changed: "unknown" })
    expect(asRead).toMatchObject({
      kind: "no-answer",
      changed: "no",
      message: "request failed (502)",
    })
  })

  it("reads a plain-text refusal as wrong with the text as its sentence", async () => {
    const outcome = await readReply(reply(400, "  That name is taken.  \n"), change)
    expect(outcome).toMatchObject({
      kind: "wrong",
      reason: null,
      message: "That name is taken.",
      reply: { status: 400, text: "That name is taken." },
    })
  })

  it("reads a 423 as driven and a 409 as try again", async () => {
    expect((await readReply(reply(423, "Driven elsewhere."), change)).kind).toBe("driven")
    expect((await readReply(reply(409, "Busy."), change)).kind).toBe("try-again")
  })

  it("reads a bare 423 as a row another device drives and a bare 429 as too many attempts", async () => {
    expect(await readReply(reply(423, ""), change)).toMatchObject({
      kind: "driven",
      reason: "driven",
    })
    expect(await readReply(reply(429, ""), change)).toMatchObject({
      kind: "try-again",
      reason: "rate-limited",
    })
  })

  it.each(["constructor", "toString", "__proto__", "hasOwnProperty"])(
    "reads a failure header or code named %s as an answer with no known reason",
    async (name) => {
      const byHeader = await readReply(reply(400, "No.", { "x-dux-failure": name }), change)
      const byCode = await readReply(json(400, { error: name }), change)
      for (const outcome of [byHeader, byCode]) {
        expect(outcome).toMatchObject({ kind: "wrong", reason: null, subject: null })
      }
    },
  )
})

describe("the older answers", () => {
  it.each([
    ["refused", 400, "wrong", "refused"],
    ["half-saved", 500, "failed", "half-saved"],
    ["no-answer", 503, "no-answer", "no-answer"],
    ["not-sent", 503, "no-answer", "not-sent"],
    ["in-the-way", 409, "try-again", "in-the-way"],
  ])("reads x-dux-failure %s as %s", async (token, status, kind, reason) => {
    const outcome = await readReply(
      reply(status, "The sentence.", { "x-dux-failure": token, "x-dux-field": "env" }),
      change,
    )
    expect(outcome).toMatchObject({ kind, reason, field: "env", message: "The sentence." })
  })

  it("reads a 202 still writing as running under its record", async () => {
    const outcome = await readReply(
      reply(202, "Saving.", {
        "x-dux-failure": "still-writing",
        "x-dux-operation": "op-3",
      }),
      change,
    )
    expect(outcome).toMatchObject({ kind: "running", operation: "op-3", taken: true })
  })

  it("reads a 202 whose body is no record as running under no operation, keeping the body and never its raw JSON as a sentence", async () => {
    const outcome = await readReply(json(202, { op_id: "op-9" }), change)
    expect(outcome).toMatchObject({
      kind: "running",
      operation: null,
      body: { op_id: "op-9" },
      message: "",
      prose: "",
    })
  })

  it("reads a 202 with a sentence as running with that sentence", async () => {
    const outcome = await readReply(reply(202, "Still saving."), change)
    expect(outcome).toMatchObject({ kind: "running", operation: null, message: "Still saving." })
  })

  it.each([
    ["succeeded", "done"],
    ["running", "running"],
    ["unknown", "running"],
    ["partial", "partly-done"],
    ["failed", "failed"],
  ])("reads a 202 whose record %s as %s", async (state, kind) => {
    const outcome = await readReply(json(202, { id: "op-1", state, created: [] }), change)
    expect(outcome).toMatchObject({ kind, operation: "op-1", taken: true, message: "", prose: "" })
  })

  it.each([
    [409, { error: "changed", message: "The list changed." }, "try-again", "changed", null],
    [409, { error: "config_changed", message: "m" }, "try-again", "changed", "config-file"],
    [409, { error: "attached", blockers: [] }, "try-again", "attached", null],
    [404, { error: "unknown_operation" }, "wrong", "unknown", "operation"],
    [404, { error: "not_found" }, "wrong", "unknown", "route"],
    [422, { error: "unmappable", message: "m" }, "wrong", "unmappable", null],
    [409, { existing_branch: { name: "f", location: "local" } }, "try-again", "existing-branch", null],
    [409, { modified: null, size: null, deleted: true }, "try-again", "changed", "file"],
    [409, { message: "Another create runs.", operation: "op-2" }, "try-again", "create-in-flight", null],
    [401, { error: "auth_required" }, "auth", "auth-required", null],
    [403, { error: "blocked" }, "auth", "blocked", null],
    [503, { error: "auth_config_invalid" }, "auth", "auth-config-invalid", null],
    [401, { error: "wrong_password", message: "m" }, "wrong", "wrong-password", null],
  ])("reads a %i %j as %s, never with its JSON as the sentence", async (status, body, kind, reason, subject) => {
    const said = "message" in body ? body.message : `request failed (${String(status)})`
    const outcome = await readReply(json(status, body), change)
    expect(outcome).toMatchObject({ kind, reason, subject, body, message: said, prose: said })
  })

  it("reads a 2xx that skipped fields as partly done, still taken", async () => {
    const outcome = await readReply(
      reply(202, "", { "x-dux-not-tried": "env", "x-dux-field": "startup_command" }),
      change,
    )
    expect(outcome).toMatchObject({ kind: "partly-done", taken: true })
  })

  it.each([200, 201])(
    "reads a %i whose JSON body carries a message as done with that message, never raw JSON",
    async (status) => {
      const sentence = "The save ended."
      const outcome = await readReply(json(status, { message: sentence }), change)
      expect(outcome).toMatchObject({ kind: "done", message: sentence, prose: sentence })
    },
  )

  it("reads a 202 without a record that also skipped fields as partly done with dux's sentence, never raw JSON", async () => {
    const sentence = "dux took the request, but its record is no longer there."
    const outcome = await readReply(
      json(
        202,
        { message: sentence },
        {
          "x-dux-accepted": "without-record",
          "x-dux-field": "startup_command",
          "x-dux-not-tried": "env",
        },
      ),
      change,
    )
    expect(outcome).toMatchObject({
      kind: "partly-done",
      taken: true,
      field: "startup_command",
      stopped: { field: "startup_command", done: [], notTried: ["env"] },
      message: sentence,
      prose: sentence,
    })
  })
})

function stubFetch(answer: (path: string, init: RequestInit) => Promise<Response>) {
  const fetchMock = vi.fn(answer)
  vi.stubGlobal("fetch", fetchMock)
  return fetchMock
}

function hangUntilAborted(_path: string, init: RequestInit): Promise<Response> {
  return new Promise((_resolve, reject) => {
    init.signal?.addEventListener("abort", () => {
      reject(new DOMException("The operation was aborted.", "AbortError"))
    })
  })
}

describe("the reasons that mean no reply came", () => {
  it.each(["timeout", "network", "aborted", "unbuilt"] as const)("lists %s", (reason) => {
    expect(isUnansweredReason(reason)).toBe(true)
  })

  it.each(["unavailable", "no-answer", "not-sent", null] as const)("does not list %s", (reason) => {
    expect(isUnansweredReason(reason)).toBe(false)
  })
})

describe("send", () => {
  it("resolves a body that cannot be turned into JSON as a request that was not sent", async () => {
    const fetchMock = stubFetch(async () => json(200, {}))
    const circular: Record<string, unknown> = {}
    circular.self = circular
    const outcome = await send("POST", "/api/v1/x", { change: true, json: circular })
    expect(fetchMock).not.toHaveBeenCalled()
    expect(outcome).toMatchObject({ kind: "no-answer", changed: "no", taken: false })
    expect(outcome.message).toContain("nothing changed")
  })

  it("reads a rejected fetch as no answer over the network", async () => {
    stubFetch(async () => {
      throw new TypeError("Failed to fetch")
    })
    const outcome = await send("POST", "/api/v1/x", { change: true, json: {} })
    expect(outcome).toMatchObject({
      kind: "no-answer",
      reason: "network",
      changed: "unknown",
      message: "Could not reach the server.",
    })
  })

  it("reads a change that outlived its caller's deadline as an unknown outcome, not as unreachable", async () => {
    vi.useFakeTimers()
    stubFetch(hangUntilAborted)
    const pending = send("POST", "/api/v1/x", { change: true, json: {}, timeoutMs: 30_000 })
    await vi.advanceTimersByTimeAsync(30_000)
    const outcome = await pending
    expect(outcome).toMatchObject({ kind: "no-answer", reason: "timeout", changed: "unknown" })
    expect(outcome.message).not.toBe("Could not reach the server.")
    expect(outcome.message).toContain("30 seconds")
  })

  it("reads a read sent with POST that outlived its deadline as not changed", async () => {
    vi.useFakeTimers()
    stubFetch(hangUntilAborted)
    const pending = send("POST", "/api/v1/x", { change: false, json: {}, timeoutMs: 15_000 })
    await vi.advanceTimersByTimeAsync(15_000)
    const outcome = await pending
    expect(outcome).toMatchObject({ kind: "no-answer", reason: "timeout", changed: "no" })
    expect(outcome.message).toBe(
      "The server did not answer within 15 seconds. Try again in a moment.",
    )
  })

  it("reads the caller's cancellation apart from a timeout", async () => {
    stubFetch(hangUntilAborted)
    const caller = new AbortController()
    const pending = send("GET", "/api/v1/x", { change: false, signal: caller.signal })
    caller.abort()
    expect(await pending).toMatchObject({ kind: "no-answer", reason: "aborted" })
  })

  it.each([
    ["GET", false],
    ["POST", true],
  ])("sets no deadline on a %s unless its caller gives one", async (method, isChange) => {
    vi.useFakeTimers()
    stubFetch(hangUntilAborted)
    let settled = false
    void send(method, "/api/v1/x", { change: isChange }).then(() => {
      settled = true
    })
    await vi.advanceTimersByTimeAsync(600_000)
    expect(settled).toBe(false)
  })
})
