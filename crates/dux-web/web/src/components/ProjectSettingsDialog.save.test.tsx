// @vitest-environment jsdom
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react"

import { duxAnswer } from "@/test/duxAnswer"
import { FakeWebSocket } from "@/test/fakeWebSocket"
import { installBootStubs } from "@/test/bootStubs"

const warnings: Array<{ text: string; sticky: boolean }> = []
const errors: Array<{ text: string; sticky: boolean }> = []
const dismissed: string[] = []
const statuses: string[] = []

vi.mock("@/lib/notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/notify")>()
  return {
    ...actual,
    notifyWarning: (...args: Parameters<typeof actual.notifyWarning>) => {
      warnings.push({ text: actual.noticeText(args[0]), sticky: args[1]?.sticky ?? false })
      actual.notifyWarning(...args)
    },
    notifyError: (...args: Parameters<typeof actual.notifyError>) => {
      errors.push({ text: actual.noticeText(args[0]), sticky: args[1]?.sticky ?? false })
      actual.notifyError(...args)
    },
    dismissNotification: (id: string) => {
      dismissed.push(id)
      actual.dismissNotification(id)
    },
    notifyStatus: (...args: Parameters<typeof actual.notifyStatus>) => {
      statuses.push(actual.noticeText(args[1]))
      actual.notifyStatus(...args)
    },
  }
})

const held: Array<(response: Response) => void> = []
const patchBodies: unknown[] = []

const fetchMock = vi.fn((url: string, init?: RequestInit) => {
  const u = String(url)
  if (u.includes("/api/v1/auth/status")) {
    return Promise.resolve(
      new Response(
        JSON.stringify({ password_set: false, required_here: false, signed_in: false }),
        { status: 200, headers: { "content-type": "application/json" } },
      ),
    )
  }
  if (u.includes("/api/v1/bootstrap")) {
    return Promise.resolve(
      new Response(JSON.stringify({ available_providers: ["claude", "codex"] }), {
        status: 200,
        headers: { "content-type": "application/json" },
      }),
    )
  }
  if (u.includes("/api/v1/workspace")) {
    return Promise.resolve(
      new Response(
        JSON.stringify({
          projects: [
            {
              id: "p1",
              name: "acme",
              env: {},
              startup_command: null,
              explicit_default_provider: null,
              auto_reopen_agents: null,
            },
          ],
          sessions: [],
          terminals: [],
          sidebar: { groups: [], agentless_start: null },
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      ),
    )
  }
  if (u === "/api/v1/projects/p1" && init?.method === "PATCH") {
    patchBodies.push(init.body ? JSON.parse(String(init.body)) : undefined)
    return new Promise<Response>((resolve) => {
      held.push(resolve)
    })
  }
  return Promise.resolve(
    new Response("{}", { status: 200, headers: { "content-type": "application/json" } }),
  )
})

installBootStubs()
vi.stubGlobal("WebSocket", FakeWebSocket)
vi.stubGlobal("fetch", fetchMock)

const store = await import("@/lib/store")
const { ProjectSettingsDialog } = await import("./ProjectSettingsDialog")

async function openDialog() {
  await waitFor(() => {
    expect(store.getSnapshot().spine).not.toBeNull()
    expect(store.getSnapshot().bootstrap).not.toBeNull()
  })
  render(<ProjectSettingsDialog />)
  act(() => store.openProjectSettings("p1"))
  await waitFor(() => expect(screen.getByRole("button", { name: "Save" })).toBeTruthy())
}

function editStartupAndEnv() {
  fireEvent.change(screen.getByRole("textbox", { name: "Startup command" }), {
    target: { value: "make" },
  })
  fireEvent.change(screen.getByRole("textbox", { name: "Environment" }), {
    target: { value: "FOO=1" },
  })
}

beforeEach(() => {
  held.length = 0
  patchBodies.length = 0
  warnings.length = 0
  errors.length = 0
  dismissed.length = 0
  statuses.length = 0
  fetchMock.mockClear()
})

afterEach(() => {
  cleanup()
  act(() => store.closeProjectSettings())
  vi.useRealTimers()
})

afterAll(() => {
  store.eventsSocket.dispose()
  vi.unstubAllGlobals()
})

describe("ProjectSettingsDialog saves through projectsApi and the store", () => {
  it("shows dux's refusal with chips, reseeds applied fields from HTTP headers, and retries only what was left", async () => {
    await openDialog()
    editStartupAndEnv()
    fireEvent.click(screen.getByRole("button", { name: "Save" }))
    await waitFor(() => expect(held).toHaveLength(1))
    expect(patchBodies).toEqual([{ startup_command: "make", env: { FOO: "1" } }])

    await act(async () =>
      held[0](
        duxAnswer(
          500,
          { "x-dux-reason": "failed", "x-dux-field": "env", "x-dux-done": "startup_command" },
          [
            "Could not write the environment for ",
            { name: "acme", quoted: true },
            ". The startup command was saved.",
          ],
        ),
      ),
    )

    const alert = await screen.findByRole("alert")
    expect(alert.textContent).toContain(
      "Could not write the environment for acme. The startup command was saved.",
    )
    expect(alert.querySelector("code")?.textContent).toBe("acme")
    expect(screen.getByRole("textbox", { name: "Startup command" })).toHaveProperty("value", "make")
    expect(screen.getByRole("textbox", { name: "Environment" })).toHaveProperty("value", "FOO=1")
    expect(store.getSnapshot().projectSettingsTarget).toBe("p1")
    expect(errors).toEqual([])

    fireEvent.click(screen.getByRole("button", { name: "Save" }))
    await waitFor(() => expect(held).toHaveLength(2))
    expect(patchBodies[1]).toEqual({ env: { FOO: "1" } })

    await act(async () =>
      held[1](
        new Response("{}", {
          status: 200,
          headers: { "content-type": "application/json" },
        }),
      ),
    )
    await waitFor(() => expect(store.getSnapshot().projectSettingsTarget).toBeNull())
  })

  it("tells a 202 partial record once in the open dialog and suppresses dux's status for the same record", async () => {
    await openDialog()
    editStartupAndEnv()
    fireEvent.click(screen.getByRole("button", { name: "Save" }))
    await waitFor(() => expect(held).toHaveLength(1))

    const sentence = "Only part of the environment was saved. The startup command was saved."
    await act(async () =>
      held[0](
        new Response(
          JSON.stringify({
            id: "op-6",
            state: "partial",
            kind: "config.write",
            message: sentence,
          }),
          {
            status: 202,
            headers: {
              "content-type": "application/json",
              "x-dux-operation": "op-6",
              "x-dux-field": "env",
              "x-dux-done": "startup_command",
            },
          },
        ),
      ),
    )

    expect((await screen.findByRole("status")).textContent).toContain(sentence)
    expect(dismissed).toContain("op-6")
    expect(warnings).toEqual([])
    expect(errors).toEqual([])

    act(() =>
      store.eventsSocket.onEvent({
        event: "status",
        key: "op-6",
        tone: "warning",
        message: sentence,
      }),
    )
    expect(statuses).toEqual([])

    fireEvent.click(screen.getByRole("button", { name: "Save" }))
    await waitFor(() => expect(held).toHaveLength(2))
    expect(patchBodies[1]).toEqual({ env: { FOO: "1" } })
  })

  it("counts the field a 202 succeeded record wrote as saved and tells its end once", async () => {
    await openDialog()
    editStartupAndEnv()
    fireEvent.click(screen.getByRole("button", { name: "Save" }))
    await waitFor(() => expect(held).toHaveLength(1))

    const sentence = "Saved the startup command. Not attempted: the environment."
    await act(async () =>
      held[0](
        new Response(
          JSON.stringify({
            id: "op-8",
            state: "succeeded",
            kind: "config.write",
            message: sentence,
          }),
          {
            status: 202,
            headers: {
              "content-type": "application/json",
              "x-dux-operation": "op-8",
              "x-dux-field": "startup_command",
              "x-dux-not-tried": "env",
            },
          },
        ),
      ),
    )

    expect((await screen.findByRole("status")).textContent).toContain(sentence)
    expect(dismissed).toContain("op-8")
    expect(warnings).toEqual([])
    expect(errors).toEqual([])

    act(() =>
      store.eventsSocket.onEvent({
        event: "status",
        key: "op-8",
        tone: "success",
        message: sentence,
      }),
    )
    expect(statuses).toEqual([])

    fireEvent.click(screen.getByRole("button", { name: "Save" }))
    await waitFor(() => expect(held).toHaveLength(2))
    expect(patchBodies[1]).toEqual({ env: { FOO: "1" } })
  })

  it("keeps a 202 partial record on screen until dismissed after Close while saving, and tells it once", async () => {
    await openDialog()
    editStartupAndEnv()
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] })
    try {
      fireEvent.click(screen.getByRole("button", { name: "Save" }))
      expect(held).toHaveLength(1)
      act(() => vi.advanceTimersByTime(5000))
      fireEvent.click(screen.getByRole("button", { name: "Close while saving" }))
      expect(store.getSnapshot().projectSettingsTarget).toBeNull()
    } finally {
      vi.useRealTimers()
    }

    const sentence = "Only part of the environment was saved. The startup command was saved."
    await act(async () =>
      held[0](
        new Response(
          JSON.stringify({
            id: "op-7",
            state: "partial",
            kind: "config.write",
            message: sentence,
          }),
          {
            status: 202,
            headers: {
              "content-type": "application/json",
              "x-dux-operation": "op-7",
              "x-dux-field": "env",
              "x-dux-done": "startup_command",
            },
          },
        ),
      ),
    )

    expect(warnings).toEqual([{ text: sentence, sticky: true }])
    expect(dismissed).toContain("op-7")
    act(() =>
      store.eventsSocket.onEvent({
        event: "status",
        key: "op-7",
        tone: "warning",
        message: sentence,
      }),
    )
    expect(statuses).toEqual([])
  })

  it("shows dux's sentence, never raw JSON, for a 202 without a record that skipped later fields", async () => {
    await openDialog()
    editStartupAndEnv()
    fireEvent.click(screen.getByRole("button", { name: "Save" }))
    await waitFor(() => expect(held).toHaveLength(1))

    const sentence = "dux took the request, but keeps no record of it."
    await act(async () =>
      held[0](
        new Response(JSON.stringify({ message: sentence }), {
          status: 202,
          headers: {
            "content-type": "application/json",
            "x-dux-accepted": "without-record",
            "x-dux-field": "startup_command",
            "x-dux-not-tried": "env",
          },
        }),
      ),
    )

    const status = await screen.findByRole("status")
    expect(status.textContent).toBe(sentence)
    expect(status.textContent).not.toContain('{"message"')
    expect(store.getSnapshot().projectSettingsTarget).toBe("p1")
  })
})
