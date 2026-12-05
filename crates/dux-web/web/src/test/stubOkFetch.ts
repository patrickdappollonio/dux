import { vi } from "vitest"

export function stubOkFetch(status = 200, jsonBody: unknown = {}) {
  const fetchMock = vi.fn(async () => ({
    ok: status >= 200 && status < 300,
    status,
    json: async () => jsonBody,
    text: async () => (jsonBody ? JSON.stringify(jsonBody) : ""),
    headers: { get: () => null },
  })) as unknown as typeof fetch
  vi.stubGlobal("fetch", fetchMock)
  return fetchMock as unknown as ReturnType<typeof vi.fn>
}
