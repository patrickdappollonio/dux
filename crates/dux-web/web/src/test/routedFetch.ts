import { vi } from "vitest"

type FetchLike = (input: unknown, init?: unknown) => Promise<Response>

const offline: FetchLike = () => Promise.reject(new Error("offline test"))

/**
 * Replaces the global fetch with one whose queue answers only the requests
 * `routed` accepts.
 *
 * The real store keeps loading and probing auth on its own timers through the
 * same global fetch, so a reply queued with `mockResolvedValueOnce` on a bare
 * stub goes to whichever request asks first, and a background one can take it
 * from the request the test queued it for. Every other request goes to `rest`
 * and fails as offline unless the test gives it an answer. A routed request
 * with nothing queued goes to `rest` too.
 */
export function stubRoutedFetch(routed: (url: string) => boolean, rest: FetchLike = offline) {
  const queue = vi.fn((input: unknown, init?: unknown) => rest(input, init))
  vi.stubGlobal("fetch", (input: unknown, init?: unknown) =>
    routed(String(input)) ? queue(input, init) : rest(input, init),
  )
  return queue
}
