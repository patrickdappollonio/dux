import { afterEach, describe, expect, it, vi } from "vitest"

import { SetChangedError } from "./configApi"
import { RecordFailedError, ReplyError } from "./jsonRequest"
import { ProvidersApiError, providersApi, type ProvidersSnapshot } from "./providersApi"
import { isRowDriven } from "./rowDriven"
import { KNOWN_CLIS } from "@/test/knownClis"

afterEach(() => {
  vi.unstubAllGlobals()
})

const SAMPLE_SNAPSHOT: ProvidersSnapshot = {
  default_provider: "claude",
  version: "a1b2c3d4e5f60708",
  clis: KNOWN_CLIS,
  providers: [
    {
      name: "claude",
      built_in: true,
      settings: {
        command: "claude",
        args: [],
        resume_args: ["--continue"],
        resume_wait_timeout_ms: 0,
        install_hint: "curl -fsSL https://claude.ai/install.sh | bash",
        forward_scroll: false,
        web_dragdrop_paste: "bare",
        cli: null,
        track_conversations: true,
        track_status: true,
        approval_hook: true,
      },
      shipped: {
        command: "claude",
        args: [],
        resume_args: ["--continue"],
        resume_wait_timeout_ms: 0,
        install_hint: "curl -fsSL https://claude.ai/install.sh | bash",
        forward_scroll: false,
        web_dragdrop_paste: "bare",
        cli: null,
        track_conversations: true,
        track_status: true,
        approval_hook: true,
      },
      usage: {
        is_default: true,
        projects: [],
        agents: [],
        tabs: [],
      },
    },
  ],
}

describe("providersApi.read", () => {
  it("GETs /api/v1/providers and returns the snapshot", async () => {
    const fetchMock = vi.fn(async () => ({
      ok: true,
      status: 200,
      json: async () => SAMPLE_SNAPSHOT,
      text: async () => JSON.stringify(SAMPLE_SNAPSHOT),
    }))
    vi.stubGlobal("fetch", fetchMock)

    const result = await providersApi.read()
    expect(result).toEqual(SAMPLE_SNAPSHOT)
    expect(fetchMock).toHaveBeenCalledTimes(1)
    const [path, opts] = fetchMock.mock.calls[0] as [string, RequestInit]
    expect(path).toBe("/api/v1/providers")
    expect(opts.method ?? "GET").toBe("GET")
  })
})

describe("providersApi.save", () => {
  it("PUTs providers, default_provider, and version to /api/v1/providers", async () => {
    const reply = {
      version: "fedcba9876543210",
      default_provider: "claude",
      message: "Saved provider settings.",
    }
    const fetchMock = vi.fn(async () => ({
      ok: true,
      status: 200,
      text: async () => JSON.stringify(reply),
    }))
    vi.stubGlobal("fetch", fetchMock)

    const saved = await providersApi.save({
      providers: [
        {
          name: "claude",
          settings: SAMPLE_SNAPSHOT.providers[0].settings,
        },
      ],
      default_provider: "claude",
      version: SAMPLE_SNAPSHOT.version,
    })

    expect(saved).toEqual({ kind: "saved", ...reply })
    const [path, opts] = fetchMock.mock.calls[0] as [string, RequestInit]
    expect(path).toBe("/api/v1/providers")
    expect(opts.method).toBe("PUT")
    expect(JSON.parse(opts.body as string)).toEqual({
      providers: [
        {
          name: "claude",
          settings: SAMPLE_SNAPSHOT.providers[0].settings,
        },
      ],
      default_provider: "claude",
      version: SAMPLE_SNAPSHOT.version,
    })
  })

  it("appends ?force_connected=true when forceConnected is set without sending it in the body", async () => {
    const fetchMock = vi.fn(async () => ({
      ok: true,
      status: 200,
      text: async () => JSON.stringify({ message: "Saved provider settings." }),
    }))
    vi.stubGlobal("fetch", fetchMock)

    await providersApi.save({
      providers: [{ name: "claude", settings: SAMPLE_SNAPSHOT.providers[0].settings }],
      forceConnected: true,
    })

    const [path, opts] = fetchMock.mock.calls[0] as [string, RequestInit]
    expect(path).toBe("/api/v1/providers?force_connected=true")
    expect(JSON.parse(opts.body as string)).not.toHaveProperty("forceConnected")
  })

  it("throws SetChangedError on 409 changed for the set", async () => {
    const body = JSON.stringify({
      error: "changed",
      message: "The provider list changed after this dialog read it, so nothing was saved.",
    })
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({
        ok: false,
        status: 409,
        text: async () => body,
        headers: {
          get: (name: string) =>
            name === "x-dux-reason"
              ? "changed"
              : name === "x-dux-subject"
                ? "set"
                : null,
        },
      })),
    )

    const err = await providersApi
      .save({ providers: [], version: "stale" })
      .catch((e: unknown) => e)
    expect(err).toBeInstanceOf(SetChangedError)
    expect((err as Error).message).toContain("provider list changed")
  })

  it.each([
    ["another subject", "config-file"],
    ["no subject", null],
  ] as const)(
    "throws ProvidersApiError rather than SetChangedError on 409 changed with %s",
    async (_label, subject) => {
      const sentence = "Something else changed while saving."
      vi.stubGlobal(
        "fetch",
        vi.fn(async () =>
          new Response(JSON.stringify({ error: "changed", message: sentence }), {
            status: 409,
            headers: {
              "content-type": "application/json",
              "x-dux-reason": "changed",
              ...(subject === null ? {} : { "x-dux-subject": subject }),
            },
          }),
        ),
      )

      const err = await providersApi
        .save({ providers: [], version: "stale" })
        .catch((e: unknown) => e)
      expect(err).toBeInstanceOf(ProvidersApiError)
      expect(err).not.toBeInstanceOf(SetChangedError)
      expect(err).toMatchObject({ status: 409, reason: "changed", subject, said: sentence })
    },
  )

  it("throws an error recognized by isRowDriven on 423 Locked", async () => {
    const sentence =
      'This would also change the agent "alpha", which is being driven from Firefox right now.'
    vi.stubGlobal(
      "fetch",
      vi.fn(async () =>
        new Response(sentence, {
          status: 423,
          headers: { "x-dux-reason": "driven" },
        }),
      ),
    )

    const err = await providersApi.save({ providers: [] }).catch((e: unknown) => e)
    expect(isRowDriven(err)).toBe(true)
    expect((err as Error).message).toBe(sentence)
  })

  it.each([
    ["save", () => providersApi.save({ providers: [] }), /within 15 seconds, so it is not known whether/],
    ["read", () => providersApi.read(), /within 15 seconds\. Try again/],
  ])("gives a %s fifteen seconds, and says so", async (_name, call, sentence) => {
    vi.useFakeTimers()
    try {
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
      let error: unknown = null
      void (call() as Promise<unknown>).catch((e: unknown) => {
        error = e
      })
      await vi.advanceTimersByTimeAsync(15_000)
      expect(error).toBeInstanceOf(Error)
      expect((error as Error).message).toMatch(sentence)
    } finally {
      vi.useRealTimers()
    }
  })

  it("reads an unreadable request as invalid with the server sentence on 400", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({
        ok: false,
        status: 400,
        text: async () =>
          JSON.stringify({
            error: "invalid",
            message: 'Provider "bad" has no command.',
          }),
        headers: {
          get: (name: string) => (name === "x-dux-reason" ? "invalid" : null),
        },
      })),
    )

    const err = await providersApi.save({ providers: [] }).catch((e: unknown) => e)
    expect(err).toBeInstanceOf(ReplyError)
    expect(err).not.toBeInstanceOf(SetChangedError)
    expect(isRowDriven(err)).toBe(false)
    expect(err).toMatchObject({
      status: 400,
      reason: "invalid",
      said: 'Provider "bad" has no command.',
    })
  })

  it("reads a save dux could not write by its failed reason and dux's sentence", async () => {
    const sentence = ["Could not save provider ", { name: "aider", quoted: false }, "."]
    vi.stubGlobal(
      "fetch",
      vi.fn(async () =>
        new Response(
          JSON.stringify({
            error: "failed",
            message: "Could not save provider aider.",
            segments: sentence,
          }),
          {
            status: 500,
            headers: { "content-type": "application/json", "x-dux-reason": "failed" },
          },
        ),
      ),
    )

    const err = await providersApi.save({ providers: [] }).catch((e: unknown) => e)
    expect(err).toBeInstanceOf(ReplyError)
    expect(err).toMatchObject({ status: 500, reason: "failed", said: sentence })
  })

  it("reads a save written to one place and not the other as half-saved with its record", async () => {
    const sentence = "The providers were written to config.toml but not to the database."
    vi.stubGlobal(
      "fetch",
      vi.fn(async () =>
        new Response(
          JSON.stringify({ error: "half-saved", message: sentence }),
          {
            status: 500,
            headers: {
              "content-type": "application/json",
              "x-dux-reason": "half-saved",
              "x-dux-operation": "op-3",
            },
          },
        ),
      ),
    )

    const err = await providersApi.save({ providers: [] }).catch((e: unknown) => e)
    expect(err).toBeInstanceOf(ReplyError)
    expect(err).toMatchObject({ status: 500, reason: "half-saved", operation: "op-3", said: sentence })
  })

  it("reads a 202 record that already failed as that record's refusal", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () =>
        new Response(
          JSON.stringify({
            id: "op-4",
            state: "failed",
            kind: "config.write",
            message: "The provider list could not be written.",
          }),
          {
            status: 202,
            headers: { "content-type": "application/json", "x-dux-operation": "op-4" },
          },
        ),
      ),
    )

    const err = await providersApi.save({ providers: [] }).catch((e: unknown) => e)
    expect(err).toBeInstanceOf(RecordFailedError)
    expect(err).toMatchObject({
      operation: "op-4",
      message: "The provider list could not be written.",
    })
  })

  it("reads a 202 record that ended partly as a refusal, never as still being written", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () =>
        new Response(
          JSON.stringify({
            id: "op-5",
            state: "partial",
            kind: "config.write",
            message: "Only the other providers were written.",
          }),
          {
            status: 202,
            headers: { "content-type": "application/json", "x-dux-operation": "op-5" },
          },
        ),
      ),
    )

    const err = await providersApi.save({ providers: [] }).catch((e: unknown) => e)
    expect(err).toBeInstanceOf(ReplyError)
    expect(err).toMatchObject({
      kind: "partly-done",
      operation: "op-5",
      said: "Only the other providers were written.",
    })
  })

  it("returns what dux took without a record, with its sentence", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () =>
        new Response(JSON.stringify({ message: "dux took the save, but keeps no record of it." }), {
          status: 202,
          headers: {
            "content-type": "application/json",
            "x-dux-accepted": "without-record",
          },
        }),
      ),
    )

    const taken = await providersApi.save({ providers: [] })
    expect(taken).toEqual({
      kind: "unrecorded",
      said: "dux took the save, but keeps no record of it.",
    })
  })

  it("never invents a sentence for a save whose answer carried none", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({
        ok: true,
        status: 200,
        text: async () => JSON.stringify({ version: "v2" }),
      })),
    )

    const saved = await providersApi.save({ providers: [] })
    expect(saved).toMatchObject({ kind: "saved", version: "v2", message: "" })
    expect(JSON.stringify(saved)).not.toContain("Saved provider settings.")
  })
})
