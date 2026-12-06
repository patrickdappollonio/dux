// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react"

import type { ConfirmAnswer, DuxState } from "@/lib/store"
import { chip } from "@/lib/prose"
import { installBootStubs } from "@/test/bootStubs"
import { deferred, walkConfirmAnswers } from "@/test/confirmWaits"

let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    changeAgentProvider: vi.fn(() => Promise.resolve({ kind: "went" })),
    closeChangeProvider: vi.fn(),
  }
})

const notifyError = vi.hoisted(() => vi.fn())
vi.mock("@/lib/notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/notify")>()
  return { ...actual, notifyError }
})

installBootStubs()
const { ChangeProviderDialog } = await import("./ChangeProviderDialog")
const store = await import("@/lib/store")
const changeAgentProvider = vi.mocked(store.changeAgentProvider)
const closeChangeProvider = vi.mocked(store.closeChangeProvider)

const fixLogin = {
  id: "s1",
  title: "fix-login",
  provider: "claude",
  workspace: { kind: "managed", project_id: "p1", branch_name: "fix-login", worktree_path: "/wt" },
}

function seed(target: string | null) {
  mockState = {
    changeProviderTarget: target,
    bootstrap: { available_providers: ["claude", "codex"] },
    spine: { projects: [], sessions: [fixLogin] },
  } as unknown as DuxState
}

const picker = () => screen.getByRole("combobox", { name: "Provider" })

async function pickCodex() {
  fireEvent.click(picker())
  const option = await screen.findByRole("option", { name: "codex" })
  // base-ui commits a click only after a pointerdown on the same item.
  fireEvent.pointerDown(option, { pointerType: "mouse" })
  fireEvent.click(option)
  await vi.waitFor(() => expect(picker().textContent).toContain("codex"))
}

beforeEach(() => {
  installBootStubs()
  changeAgentProvider.mockClear()
  closeChangeProvider.mockClear()
  notifyError.mockClear()
})

afterEach(() => {
  cleanup()
})

describe("ChangeProviderDialog", () => {
  it("names its one select by what it picks, with no label drawn over it", () => {
    seed("s1")
    render(<ChangeProviderDialog />)
    expect(screen.getByRole("combobox", { name: "Provider" })).toBeTruthy()
    expect(screen.queryByText("Provider")).toBeNull()
  })

  it("explains the change in two paragraphs, saying folder for a standalone agent", () => {
    const state = (workspace: object) =>
      ({
        changeProviderTarget: "s1",
        bootstrap: { available_providers: ["claude", "codex"] },
        spine: { projects: [], sessions: [{ id: "s1", title: "x", provider: "claude", workspace }] },
      }) as unknown as DuxState
    const paragraphs = () =>
      (document.querySelector('[data-slot="dialog-description"]')?.innerHTML ?? "").split("<br><br>")

    mockState = state({ kind: "managed", project_id: "p1", branch_name: "x", worktree_path: "/wt" })
    render(<ChangeProviderDialog />)
    const managed = paragraphs()
    expect(managed).toHaveLength(2)
    expect(managed[0]).toContain("Nothing changes right now")
    expect(managed[1]).toContain("worked in this worktree before")
    cleanup()

    mockState = state({ kind: "folder", folder_path: "/home/me/x", folder_label: "~/x", repo_status: "no_repo" })
    render(<ChangeProviderDialog />)
    expect(paragraphs()[1]).toContain("worked in this folder before")
  })

  it("loads Change provider until dux answers, keeps dux's refusal and the pick, and closes once dux took it", async () => {
    seed("s1")
    render(<ChangeProviderDialog />)
    await pickCodex()
    await walkConfirmAnswers({
      confirm: "Change provider",
      send: changeAgentProvider,
      closed: closeChangeProvider,
      kept: () => expect(picker().textContent).toContain("codex"),
    })
    expect(changeAgentProvider).toHaveBeenCalledWith("s1", "codex")
  })

  it("opens no provider list while dux has the change", async () => {
    seed("s1")
    render(<ChangeProviderDialog />)
    await pickCodex()
    changeAgentProvider.mockReturnValueOnce(deferred<ConfirmAnswer>().promise)
    fireEvent.click(screen.getByRole("button", { name: "Change provider" }))
    fireEvent.pointerDown(picker(), { pointerType: "mouse" })
    fireEvent.click(picker())
    fireEvent.keyDown(picker(), { key: "ArrowDown" })
    await act(async () => {})
    expect(screen.queryAllByRole("option")).toEqual([])
  })

  it("tells a refusal that came after the person left in a notice, once, and closes nothing", async () => {
    seed("s1")
    const view = render(<ChangeProviderDialog />)
    await pickCodex()
    const held = deferred<ConfirmAnswer>()
    changeAgentProvider.mockReturnValueOnce(held.promise)
    fireEvent.click(screen.getByRole("button", { name: "Change provider" }))
    seed(null)
    view.rerender(<ChangeProviderDialog />)
    const said = ["dux refused ", chip("codex"), "."]
    await act(async () => held.resolve({ kind: "refused", message: said, notice: "error" }))
    expect(notifyError).toHaveBeenCalledTimes(1)
    expect(notifyError).toHaveBeenCalledWith(said)
    expect(closeChangeProvider).not.toHaveBeenCalled()
  })
})
