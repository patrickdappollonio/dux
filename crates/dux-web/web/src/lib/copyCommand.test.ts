import { afterEach, describe, expect, it, vi } from "vitest"

const copyKeepingFocus = vi.fn<(text: string) => Promise<boolean>>()
const showCopyText = vi.fn()
vi.mock("./agentCopy", () => ({ copyKeepingFocus, showCopyText }))
const notifySuccess = vi.fn()
const notifyError = vi.fn()
vi.mock("./notify", () => ({ notifySuccess, notifyError }))

const { copyCommandAction, readCopyCommand } = await import("./copyCommand")
const { proseText } = await import("./prose")

afterEach(() => vi.clearAllMocks())

describe("readCopyCommand", () => {
  it("reads the command a status offers and nothing else", () => {
    expect(readCopyCommand({ kind: "copy_command", command: "copilot --resume=ab" })).toBe(
      "copilot --resume=ab",
    )
    expect(readCopyCommand({ kind: "stop_programs", command: "x" })).toBeNull()
    expect(readCopyCommand({ kind: "copy_command", command: "" })).toBeNull()
    expect(readCopyCommand(undefined)).toBeNull()
  })
})

describe("copyCommandAction", () => {
  it("copies the command and says so on the same toast", async () => {
    copyKeepingFocus.mockResolvedValue(true)
    copyCommandAction("copilot --resume=ab", "toast-1").onClick()
    await vi.waitFor(() => expect(notifySuccess).toHaveBeenCalled())
    expect(copyKeepingFocus).toHaveBeenCalledWith("copilot --resume=ab")
    expect(notifySuccess.mock.calls[0][1]).toEqual({ id: "toast-1" })
  })

  it("offers the text to copy by hand when the browser refuses", async () => {
    copyKeepingFocus.mockResolvedValue(false)
    copyCommandAction("copilot --resume=ab", "toast-1").onClick()
    await vi.waitFor(() => expect(notifyError).toHaveBeenCalled())
    const [message, opts] = notifyError.mock.calls[0]
    expect(proseText(message)).toMatch(/refused to copy copilot --resume=ab/)
    opts.action.onClick()
    expect(showCopyText).toHaveBeenCalledWith({ source: "dux", text: "copilot --resume=ab" })
  })
})
