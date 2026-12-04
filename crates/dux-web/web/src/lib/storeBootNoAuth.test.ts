import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

// Loaded once at collection, where no test timeout applies and, with no window
// stubbed yet, the store boots nothing. Its first load is by far the slowest
// step in the file; left to the first test, a busy machine pushes that test
// past its timeout. Every test still imports its own fresh instance after
// `vi.resetModules`.
import "./store"

// Asserts that the store boots directly into the workspace with no /api/me
// round-trip and no login step. The server is trusted-local (no auth gate), so
// the boot function connects the events socket and fetches bootstrap+spine as
// soon as the gate's public status answer says no sign-in is needed.

const requestedUrls: string[] = []

const fetchMock = vi.fn(async (url: string) => {
  // The public status route answers as every dux does: no password here.
  if (String(url).includes("/api/v1/auth/status")) {
    return new Response(
      JSON.stringify({ password_set: false, required_here: false, signed_in: false }),
      { status: 200, headers: { "content-type": "application/json" } },
    )
  }
  requestedUrls.push(String(url))
  return {
    ok: true,
    status: 200,
    json: async () => ({}),
    text: async () => "{}",
    headers: { get: () => null },
  } as unknown as Response
})

class FakeWebSocket {
  static instances: FakeWebSocket[] = []
  onopen: (() => void) | null = null
  onclose: (() => void) | null = null
  onerror: (() => void) | null = null
  onmessage: (() => void) | null = null
  binaryType = ""
  readyState = 0
  constructor() {
    FakeWebSocket.instances.push(this)
  }
  close() {}
  send() {}
}

beforeEach(() => {
  requestedUrls.length = 0
  FakeWebSocket.instances = []
  vi.stubGlobal("location", { protocol: "http:", host: "localhost:0", hash: "" })
  vi.stubGlobal("localStorage", {
    getItem: () => null,
    setItem: () => {},
    removeItem: () => {},
  })
  vi.stubGlobal("window", { addEventListener: () => {} })
  vi.stubGlobal("history", { go: () => {}, replaceState: () => {} })
  vi.stubGlobal("WebSocket", FakeWebSocket)
  vi.stubGlobal("fetch", fetchMock)
  vi.resetModules()
})

// `vi.resetModules` gives the next test a fresh store but does not stop this
// one: its app socket would keep reconnecting on real timers, and every socket
// and request it makes would land on the next test's fakes.
afterEach(async () => {
  const store = await import("./store")
  store.eventsSocket.dispose()
  vi.unstubAllGlobals()
})

describe("no-auth boot", () => {
  it("settles booted=true without any /api/me request", async () => {
    const mod = await import("./store")
    // Boot runs once the gate's status answer lands, which is a real fetch, so
    // wait for it rather than assume it finishes before the import settles.
    await vi.waitFor(() => {
      expect(mod.getSnapshot().booted).toBe(true)
    })
    // Boot does issue requests: without this, a boot that fetched nothing at
    // all would satisfy the "no /api/me" check below and prove nothing.
    await vi.waitFor(() => {
      expect(requestedUrls.length).toBeGreaterThan(0)
    })
    // No /api/me call should have been made.
    expect(requestedUrls.some((u) => u.includes("/api/me"))).toBe(false)
  })

  it("connects the events socket at boot (no login step)", async () => {
    await import("./store")
    // The boot() function calls eventsSocket.connect() right after it settles
    // `booted`, and nothing else here triggers a connection.
    await vi.waitFor(() => {
      expect(FakeWebSocket.instances.length).toBeGreaterThan(0)
    })
  })

  it("initiates bootstrap and spine fetches at boot", async () => {
    await import("./store")
    await vi.waitFor(() => {
      expect(requestedUrls.some((u) => u.includes("/api/v1/bootstrap"))).toBe(true)
      expect(requestedUrls.some((u) => u.includes("/api/v1/workspace"))).toBe(true)
    })
  })
})
