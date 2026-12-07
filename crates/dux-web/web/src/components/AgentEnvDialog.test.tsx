// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react"

import type { DuxState, ProjectSaveResult } from "@/lib/store"
import { installBootStubs } from "@/test/bootStubs"

const notice = vi.hoisted(() => ({ notifyError: vi.fn(), notifyWarning: vi.fn() }))
vi.mock("@/lib/notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/notify")>()
  return { ...actual, notifyError: notice.notifyError, notifyWarning: notice.notifyWarning }
})

let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    closeAgentEnv: vi.fn(),
    updateProjectSettings: vi.fn(),
  }
})

let phone = false
vi.mock("@/hooks/use-mobile", () => ({
  MOBILE_BREAKPOINT: 768,
  isMobileViewport: () => phone,
  useIsMobile: () => phone,
}))

installBootStubs()
const { AgentEnvDialog } = await import("./AgentEnvDialog")
const store = await import("@/lib/store")
const closeAgentEnv = vi.mocked(store.closeAgentEnv)

const session = {
  id: "s1",
  title: "quacky-mallard",
  workspace: {
    kind: "managed",
    project_id: "p1",
    branch_name: "dux/s1",
    initial_branch: "dux/s1",
    branch_provenance: "created",
    source_branch: "",
    worktree_path: "",
  },
}
const project = { id: "p1", name: "acme", env: {} }

function seed(target: string | null, sessions: unknown[], projects: unknown[]) {
  mockState = {
    agentEnvTarget: target,
    spine: { sessions, projects },
  } as unknown as DuxState
}

beforeEach(() => {
  installBootStubs()
  closeAgentEnv.mockClear()
  vi.mocked(store.updateProjectSettings).mockReset()
  notice.notifyError.mockClear()
  notice.notifyWarning.mockClear()
})

afterEach(() => {
  cleanup()
  phone = false
  vi.unstubAllGlobals()
})

describe("AgentEnvDialog", () => {
  it("renders the form when session and project resolve", () => {
    seed("s1", [session], [project])
    render(<AgentEnvDialog />)
    expect(screen.getByRole("heading").textContent).toBe(
      "Environment: quacky-mallard",
    )
    expect(screen.getByText("quacky-mallard", { selector: "code" })).toBeTruthy()
    expect(screen.getByText("acme", { selector: "code" })).toBeTruthy()
    expect(closeAgentEnv).not.toHaveBeenCalled()
  })

  it("closes when the session is missing", () => {
    seed("s1", [], [project])
    render(<AgentEnvDialog />)
    expect(screen.queryByText(/Environment:/)).toBeNull()
    expect(closeAgentEnv).toHaveBeenCalled()
  })

  it("closes when the session exists but its project is missing", () => {
    seed("s1", [session], [])
    render(<AgentEnvDialog />)
    expect(screen.queryByText(/Environment:/)).toBeNull()
    expect(closeAgentEnv).toHaveBeenCalled()
  })

  it("keeps the same box, with its focus and what was typed, when the layout flips between computer and phone", () => {
    seed("s1", [session], [project])
    const { rerender } = render(<AgentEnvDialog />)
    const env = screen.getByRole("textbox", { name: "Environment variables" })
    fireEvent.change(env, { target: { value: "FOO=1" } })
    env.focus()
    phone = true
    rerender(<AgentEnvDialog />)
    expect(screen.getByRole("textbox", { name: "Environment variables" })).toBe(env)
    expect(document.activeElement).toBe(env)
    phone = false
    rerender(<AgentEnvDialog />)
    expect(screen.getByRole("textbox", { name: "Environment variables" })).toBe(env)
    expect(document.activeElement).toBe(env)
  })

  it("offers Close while saving after five seconds, and the save's late answer leaves the dialog opened since alone", async () => {
    let answer: (saved: { kind: "saved" }) => void = () => {}
    vi.mocked(store.updateProjectSettings).mockImplementation(
      () => new Promise<{ kind: "saved" }>((resolve) => (answer = resolve)),
    )
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] })
    try {
      seed("s1", [session], [project])
      const { rerender } = render(<AgentEnvDialog />)
      fireEvent.change(screen.getByRole("textbox", { name: "Environment variables" }), {
        target: { value: "FOO=1" },
      })
      fireEvent.click(screen.getByRole("button", { name: "Save" }))
      act(() => vi.advanceTimersByTime(4900))
      expect(screen.queryByRole("button", { name: "Close while saving" })).toBeNull()
      act(() => vi.advanceTimersByTime(100))
      fireEvent.click(screen.getByRole("button", { name: "Close while saving" }))
      expect(closeAgentEnv).toHaveBeenCalledTimes(1)
      seed(null, [session], [project])
      rerender(<AgentEnvDialog />)
      seed("s1", [session], [project])
      rerender(<AgentEnvDialog />)
    } finally {
      vi.useRealTimers()
    }
    closeAgentEnv.mockClear()
    await act(async () => answer({ kind: "saved" }))
    expect(closeAgentEnv).not.toHaveBeenCalled()
  })

  it("draws the note about lines Save leaves out as the form's own 12px note, read with the box", () => {
    seed("s1", [session], [project])
    render(<AgentEnvDialog />)
    const env = screen.getByRole("textbox", { name: "Environment variables" })
    fireEvent.change(env, { target: { value: "not a variable" } })
    const note = document.getElementById(env.getAttribute("aria-describedby") ?? "")!
    expect(note.textContent).toMatch(/Save leaves it out/)
    expect(note.className).toContain("text-xs")
    expect(note.className).not.toContain("text-sm")
  })

  it("shows dux's sentence in the form and keeps it open when dux stops the save", async () => {
    vi.mocked(store.updateProjectSettings).mockResolvedValue({
      kind: "stopped",
      tone: "error",
      said: "The environment for project acme names FOO twice.",
      field: "env",
      done: [],
      notTried: [],
      sticky: false,
    })
    seed("s1", [session], [project])
    render(<AgentEnvDialog />)
    fireEvent.change(screen.getByRole("textbox", { name: "Environment variables" }), {
      target: { value: "FOO=1" },
    })
    fireEvent.click(screen.getByRole("button", { name: "Save" }))

    expect((await screen.findByRole("alert")).textContent).toContain(
      "The environment for project acme names FOO twice.",
    )
    expect(screen.getByRole("textbox", { name: "Environment variables" })).toHaveProperty(
      "value",
      "FOO=1",
    )
    expect(closeAgentEnv).not.toHaveBeenCalled()
  })

  it("tells a stopped save once in a notice when the person closed while it was saving", async () => {
    let answer: (saved: ProjectSaveResult) => void = () => {}
    vi.mocked(store.updateProjectSettings).mockImplementation(
      () => new Promise<ProjectSaveResult>((resolve) => (answer = resolve)),
    )
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] })
    try {
      seed("s1", [session], [project])
      render(<AgentEnvDialog />)
      fireEvent.change(screen.getByRole("textbox", { name: "Environment variables" }), {
        target: { value: "FOO=1" },
      })
      fireEvent.click(screen.getByRole("button", { name: "Save" }))
      act(() => vi.advanceTimersByTime(5000))
      fireEvent.click(screen.getByRole("button", { name: "Close while saving" }))
    } finally {
      vi.useRealTimers()
    }

    await act(async () =>
      answer({
        kind: "stopped",
        tone: "error",
        said: "The environment for project acme could not be written.",
        field: "env",
        done: [],
        notTried: [],
        sticky: true,
      }),
    )
    expect(notice.notifyError).toHaveBeenCalledTimes(1)
    expect(notice.notifyError).toHaveBeenCalledWith(
      "The environment for project acme could not be written.",
      { sticky: true },
    )
    expect(notice.notifyWarning).not.toHaveBeenCalled()
  })
})
