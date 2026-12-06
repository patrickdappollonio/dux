// @vitest-environment jsdom
import { act, renderHook } from "@testing-library/react"
import { beforeEach, describe, expect, it, vi } from "vitest"

import type { ConfirmAnswer } from "@/lib/store"
import { deferred } from "@/test/confirmWaits"

const notifyError = vi.hoisted(() => vi.fn())
const notifyWarning = vi.hoisted(() => vi.fn())
vi.mock("@/lib/notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/notify")>()
  return { ...actual, notifyError, notifyWarning }
})

const { useConfirmWait } = await import("./use-confirm-wait")

const blocker = {
  surface: "browser" as const,
  device: null,
  address: null,
  verified: false,
  driving: false,
  target: { kind: "tab" as const, id: "b2", agent: "s1" },
  key: "k1",
}

beforeEach(() => {
  notifyError.mockClear()
  notifyWarning.mockClear()
})

// Presses the confirm, then leaves the dialog or not before dux answers `answer`.
async function answered(answer: ConfirmAnswer, { left }: { left: boolean }) {
  const view = renderHook(({ open }) => useConfirmWait(open, "s1"), {
    initialProps: { open: true },
  })
  const held = deferred<ConfirmAnswer>()
  let closes: Promise<boolean> = Promise.resolve(false)
  act(() => {
    closes = view.result.current.confirm(() => held.promise)
  })
  if (left) view.rerender({ open: false })
  await act(async () => {
    held.resolve(answer)
    await closes
  })
  return { view, closes: await closes }
}

const refused: ConfirmAnswer = { kind: "refused", message: "dux said no.", notice: "error" }
const unsure: ConfirmAnswer = {
  kind: "refused",
  message: "It is not known whether it was done.",
  notice: "warning",
}
const attached: ConfirmAnswer = {
  kind: "attached",
  blockers: [blocker],
  message: "Somebody is attached, so dux did not go ahead.",
}

describe("a confirm dialog's wait for dux", () => {
  it("shows a refusal once, in the dialog, while the dialog is open", async () => {
    const { view, closes } = await answered(refused, { left: false })
    expect(closes).toBe(false)
    expect(view.result.current.refusal).toBe("dux said no.")
    expect(notifyError).not.toHaveBeenCalled()
    expect(notifyWarning).not.toHaveBeenCalled()
  })

  it("names who is attached in the dialog, and raises nothing, while it is open", async () => {
    const { view } = await answered(attached, { left: false })
    expect(view.result.current.blockers).toEqual([blocker])
    expect(notifyWarning).not.toHaveBeenCalled()
  })

  it.each([
    ["a refusal as an error", refused, notifyError, "dux said no."],
    ["an unknown end as a warning", unsure, notifyWarning, "It is not known whether it was done."],
    [
      "being held back by who is attached as a warning",
      attached,
      notifyWarning,
      "Somebody is attached, so dux did not go ahead.",
    ],
  ] as const)("raises %s for a person who left the dialog", async (_, answer, raised, sentence) => {
    await answered(answer, { left: true })
    expect(raised).toHaveBeenCalledTimes(1)
    expect(raised).toHaveBeenCalledWith(sentence)
  })

  it.each([
    ["it went", { kind: "went" }],
    ["its target is gone", { kind: "gone" }],
    ["the status stream reports it", { kind: "refused", message: "dux said no.", notice: null }],
  ] as const)("raises nothing for a person who left when %s", async (_, answer) => {
    await answered(answer, { left: true })
    expect(notifyError).not.toHaveBeenCalled()
    expect(notifyWarning).not.toHaveBeenCalled()
  })
})
