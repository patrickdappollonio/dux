import { afterEach, expect, it, vi } from "vitest"
import { stubRoutedFetch } from "@/test/routedFetch"

afterEach(() => {
  vi.unstubAllGlobals()
})

it("keeps a queued reply for the request it was queued for when another one asks first", async () => {
  const queue = stubRoutedFetch((url) => url.includes("/git/"))
  queue.mockResolvedValueOnce(new Response("queued", { status: 200 }))

  await expect(fetch("/api/v1/auth/probe")).rejects.toThrow("offline test")
  const answer = await fetch("/api/v1/sessions/s1/git/stage")
  expect(await answer.text()).toBe("queued")
})

it("hands a request outside the route to the fallback the test gave it", async () => {
  const rest = vi.fn(async () => new Response("rest", { status: 200 }))
  stubRoutedFetch((url) => url.includes("/git/"), rest)

  expect(await (await fetch("/api/v1/bootstrap")).text()).toBe("rest")
})

it("hands a routed request nothing was queued for to the fallback", async () => {
  const rest = vi.fn(async () => new Response("rest", { status: 200 }))
  stubRoutedFetch((url) => url.includes("/git/"), rest)

  expect(await (await fetch("/api/v1/sessions/s1/git/stage")).text()).toBe("rest")
})
