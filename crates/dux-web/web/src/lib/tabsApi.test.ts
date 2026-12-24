import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import { AttachedError } from "./attached"
import { setConnectionId } from "./connection"
import { RecordFailedError } from "./jsonRequest"
import { TabsApiError, tabsApi } from "./tabsApi"
import { stubOkFetch } from "@/test/stubOkFetch"

// Wire-level coverage for the agent provider-tab REST client, mirroring
// `terminalsApi.test.ts`: each verb hits the exact nested endpoint with the right
// method + JSON body, stamps `X-Connection-Id`, and surfaces a non-2xx as a typed
// error.

function lastCall(fetchMock: ReturnType<typeof vi.fn>) {
  const [url, init] = fetchMock.mock.calls.at(-1) as [string, RequestInit]
  return {
    url,
    method: init.method,
    headers: init.headers as Record<string, string>,
    body: init.body as string | undefined,
  }
}

beforeEach(() => {
  setConnectionId("conn-7")
})

afterEach(() => {
  vi.unstubAllGlobals()
  setConnectionId(null)
})

describe("tabsApi", () => {
  it("create POSTs the nested tabs endpoint with the provider and returns the body", async () => {
    const fetchMock = stubOkFetch(201, { tab_id: "b1", provider: "codex" })
    const created = await tabsApi.create("s1", "codex")
    const c = lastCall(fetchMock)
    expect(c.url).toBe("/api/v1/sessions/s1/tabs")
    expect(c.method).toBe("POST")
    expect(c.headers["x-connection-id"]).toBe("conn-7")
    expect(c.headers["content-type"]).toBe("application/json")
    expect(JSON.parse(c.body ?? "{}")).toEqual({ provider: "codex" })
    expect(created).toEqual({ tab_id: "b1", provider: "codex" })
  })

  it("create omits the provider (empty body) when none is given", async () => {
    const fetchMock = stubOkFetch(201, { tab_id: "b1", provider: "claude" })
    await tabsApi.create("s1")
    expect(JSON.parse(lastCall(fetchMock).body ?? "null")).toEqual({})
  })

  it("remove DELETEs the nested tab endpoint (encoding ids) and resolves the tab that took the slot", async () => {
    const fetchMock = stubOkFetch(200, { detached: false, promoted: "b3" })
    const result = await tabsApi.remove("s 1", "b/2")
    const c = lastCall(fetchMock)
    expect(c.url).toBe("/api/v1/sessions/s%201/tabs/b%2F2")
    expect(c.method).toBe("DELETE")
    expect(c.headers["x-connection-id"]).toBe("conn-7")
    expect(result).toEqual({ accepted: { kind: "made", operation: null }, promoted: "b3" })

    // Going ahead over everybody attached is asked for only when told to.
    await tabsApi.remove("s1", "b2", ["k1", "k2"])
    expect(lastCall(fetchMock).url).toBe(
      "/api/v1/sessions/s1/tabs/b2?force_connected=k1,k2",
    )
  })

  it("remove reads the tab that took the slot from the record dux answers while the closed tab's program shuts down", async () => {
    stubOkFetch(202, {
      id: "op-4",
      kind: "tab.close",
      state: "running",
      message: "",
      created: [],
      removed: ["b2"],
      parts: [],
      detached: false,
      promoted: "b3",
    })
    const result = await tabsApi.remove("s1", "b2")
    expect(result).toEqual({ accepted: { kind: "running", operation: "op-4" }, promoted: "b3" })
  })

  it("remove asks to force-stop a tab already closing only when told to", async () => {
    const fetchMock = stubOkFetch(204, null)
    await tabsApi.remove("s1", "b2", null, true)
    expect(lastCall(fetchMock).url).toBe("/api/v1/sessions/s1/tabs/b2?force_stop=true")
    await tabsApi.remove("s1", "b2", ["k1"], true)
    expect(lastCall(fetchMock).url).toBe(
      "/api/v1/sessions/s1/tabs/b2?force_connected=k1&force_stop=true",
    )
  })

  it("remove names no promoted tab for a bodiless 204", async () => {
    const fetchMock = stubOkFetch(204, null)
    const result = await tabsApi.remove("s1", "b2")
    expect(lastCall(fetchMock).method).toBe("DELETE")
    expect(result).toEqual({ accepted: { kind: "made", operation: null }, promoted: null })
  })

  it("start POSTs the nested start endpoint, encoding both ids", async () => {
    const fetchMock = stubOkFetch(200, {})
    await tabsApi.start("s 1", "b/2")
    const c = lastCall(fetchMock)
    expect(c.url).toBe("/api/v1/sessions/s%201/tabs/b%2F2/start")
    expect(c.method).toBe("POST")
  })

  it("stop POSTs the stop endpoint, going ahead over exactly the blockers it is given", async () => {
    const fetchMock = stubOkFetch(200, {})
    await tabsApi.stop("s1", "b2")
    expect(lastCall(fetchMock).url).toBe("/api/v1/sessions/s1/tabs/b2/stop")
    expect(lastCall(fetchMock).method).toBe("POST")
    await tabsApi.stop("s1", "b2", ["k1"])
    expect(lastCall(fetchMock).url).toBe(
      "/api/v1/sessions/s1/tabs/b2/stop?force_connected=k1",
    )
  })

  it("reorder POSTs the complete tab order to the agent's reorder endpoint", async () => {
    const fetchMock = stubOkFetch(200)
    await tabsApi.reorder("s 1", ["b2", "s1"])
    const call = lastCall(fetchMock)
    expect(call.url).toBe("/api/v1/sessions/s%201/tabs/reorder")
    expect(call.method).toBe("POST")
    expect(JSON.parse(call.body ?? "{}")).toEqual({ tab_ids: ["b2", "s1"] })
  })

  it("patch PATCHes the tab endpoint with the new provider", async () => {
    const fetchMock = stubOkFetch(200, {})
    await tabsApi.patch("s1", "b1", "opencode")
    const c = lastCall(fetchMock)
    expect(c.url).toBe("/api/v1/sessions/s1/tabs/b1")
    expect(c.method).toBe("PATCH")
    expect(JSON.parse(c.body ?? "{}")).toEqual({ provider: "opencode" })
  })

  it("throws a typed TabsApiError carrying status + message on non-2xx", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () =>
        new Response(
          JSON.stringify({ error: "invalid", message: 'provider "nope" is not configured' }),
          {
            status: 400,
            headers: {
              "content-type": "application/json",
              "x-dux-reason": "invalid",
              "x-dux-field": "provider",
            },
          },
        ),
      ) as unknown as typeof fetch,
    )
    const err = await tabsApi.patch("s1", "b1", "nope").catch((e) => e)
    expect(err).toBeInstanceOf(TabsApiError)
    expect(err.status).toBe(400)
    expect(err.reason).toBe("invalid")
    expect(err.field).toBe("provider")
    expect(err.message).toBe('provider "nope" is not configured')

    // A refusal because somebody else is attached carries who, and a sentence
    // rather than the raw body.
    const blocker = {
      surface: "browser",
      device: "Mozilla/5.0 (X11; Linux x86_64) Firefox/126.0",
      address: "10.0.0.7",
      verified: false,
      driving: true,
      target: { kind: "tab", id: "b2", agent: "s1" },
      key: "k1",
    }
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({
        ok: false,
        status: 409,
        text: async () => JSON.stringify({ error: "attached", blockers: [blocker] }),
        headers: { get: (name: string) => (name === "x-dux-reason" ? "attached" : null) },
      })) as unknown as typeof fetch,
    )
    const refused = await tabsApi.remove("s1", "b2").catch((e) => e)
    expect(refused).toBeInstanceOf(AttachedError)
    expect(refused.blockers).toEqual([blocker])
    expect(refused.message).not.toContain("blockers")
  })

  it("throws RecordFailedError naming the record that had already failed", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({
        ok: true,
        status: 202,
        text: async () =>
          JSON.stringify({ id: "op-9", state: "failed", message: "The tab could not close." }),
        headers: {
          get: (name: string) => (name.toLowerCase() === "x-dux-operation" ? "op-9" : null),
        },
      })) as unknown as typeof fetch,
    )
    const err = await tabsApi.remove("s1", "b2").catch((e) => e)
    expect(err).toBeInstanceOf(RecordFailedError)
    expect(err.operation).toBe("op-9")
    expect(err.message).toBe("The tab could not close.")
  })

  it("setFocusedTab PUTs the focused-tab endpoint with the tab id", async () => {
    const fetchMock = stubOkFetch(200, {})
    await tabsApi.setFocusedTab("s1", "b1")
    const c = lastCall(fetchMock)
    expect(c.url).toBe("/api/v1/sessions/s1/focused-tab")
    expect(c.method).toBe("PUT")
    expect(c.headers["x-connection-id"]).toBe("conn-7")
    expect(JSON.parse(c.body ?? "{}")).toEqual({ tab_id: "b1" })
  })

  it("setFocusedTab sends a null tab_id to clear the memory", async () => {
    const fetchMock = stubOkFetch(200, {})
    await tabsApi.setFocusedTab("s1", null)
    expect(JSON.parse(lastCall(fetchMock).body ?? "{}")).toEqual({
      tab_id: null,
    })
  })

  it("setFocusedTab swallows a failure rather than throwing (fire-and-forget)", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({
        ok: false,
        status: 500,
        text: async () => "boom",
        headers: { get: () => null },
      })) as unknown as typeof fetch,
    )
    const consoleError = vi
      .spyOn(console, "error")
      .mockImplementation(() => {})
    await expect(tabsApi.setFocusedTab("s1", "b1")).resolves.toBeUndefined()
    expect(consoleError).toHaveBeenCalled()
    consoleError.mockRestore()
  })
})
