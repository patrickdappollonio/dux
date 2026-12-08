// @vitest-environment jsdom
import { act, renderHook } from "@testing-library/react"
import { beforeEach, describe, expect, it, vi } from "vitest"

import { chip } from "@/lib/prose"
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
    expect(view.result.current.refusalTone).toBe("error")
    expect(notifyError).not.toHaveBeenCalled()
    expect(notifyWarning).not.toHaveBeenCalled()
  })

  it("reports a warning tone for warning refusals and resets it on a later error or reopen", async () => {
    const view = renderHook(({ open, target }) => useConfirmWait(open, target), {
      initialProps: { open: true, target: "s1" as string | null },
    })
    await act(async () => {
      await view.result.current.confirm(() => Promise.resolve(unsure))
    })
    expect(view.result.current.refusal).toBe("It is not known whether it was done.")
    expect(view.result.current.refusalTone).toBe("warning")
    expect(view.result.current.refusalRetryable).toBe(false)

    await act(async () => {
      await view.result.current.confirm(() => Promise.resolve(refused))
    })
    expect(view.result.current.refusal).toBe("dux said no.")
    expect(view.result.current.refusalTone).toBe("error")

    await act(async () => {
      await view.result.current.confirm(() => Promise.resolve(unsure))
    })
    expect(view.result.current.refusalTone).toBe("warning")

    view.rerender({ open: false, target: "s1" })
    expect(view.result.current.refusal).toBeNull()
    expect(view.result.current.refusalTone).toBe("error")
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
    ["the app found its target gone before asking", { kind: "gone", message: null }],
    ["its answer opened a prompt of its own", { kind: "refused", message: "dux said no.", notice: null }],
  ] as const)("raises nothing for a person who left when %s", async (_, answer) => {
    await answered(answer, { left: true })
    expect(notifyError).not.toHaveBeenCalled()
    expect(notifyWarning).not.toHaveBeenCalled()
  })

  // The notice that the app stopped waiting is the store's, raised as the wait
  // passed, and so is the late answer's.
  it.each([false, true])("frees the dialog and shows nothing more when the app stopped waiting (left: %s)", async (left) => {
    const { view, closes } = await answered({ kind: "unanswered", later: Promise.resolve(refused) }, { left })
    expect(closes).toBe(false)
    expect(view.result.current.pending).toBe(false)
    expect(view.result.current.refusal).toBeNull()
    expect(notifyError).not.toHaveBeenCalled()
    expect(notifyWarning).not.toHaveBeenCalled()
  })

  it("closes a dialog it freed once dux's late answer is that the thing was made, and not before", async () => {
    const view = renderHook(({ open }) => useConfirmWait(open, "s1"), { initialProps: { open: true } })
    const late = deferred<ConfirmAnswer>()
    let closed: boolean | null = null
    act(() => {
      void view.result.current
        .confirm(() => Promise.resolve({ kind: "unanswered", later: late.promise }))
        .then((closes) => (closed = closes))
    })
    await act(async () => {})
    expect(view.result.current.pending).toBe(false)
    expect(closed).toBeNull()
    await act(async () => late.resolve({ kind: "went", made: "dux created it." }))
    expect(closed).toBe(true)
  })

  it("leaves a dialog the person left alone when dux's late answer is that the thing was made", async () => {
    const view = renderHook(({ open }) => useConfirmWait(open, "s1"), { initialProps: { open: true } })
    const late = deferred<ConfirmAnswer>()
    let closed: boolean | null = null
    act(() => {
      void view.result.current
        .confirm(() => Promise.resolve({ kind: "unanswered", later: late.promise }))
        .then((closes) => (closed = closes))
    })
    await act(async () => {})
    view.rerender({ open: false })
    await act(async () => late.resolve({ kind: "went", made: "dux created it." }))
    expect(closed).toBe(false)
  })

  it("keeps a freed dialog as the person left it when they changed what it holds before dux's late answer that the thing was made", async () => {
    const view = renderHook(({ draft }) => useConfirmWait(true, "s1", draft), {
      initialProps: { draft: "acme-one" },
    })
    const late = deferred<ConfirmAnswer>()
    let closed: boolean | null = null
    act(() => {
      void view.result.current
        .confirm(() => Promise.resolve({ kind: "unanswered", later: late.promise }))
        .then((closes) => (closed = closes))
    })
    await act(async () => {})
    view.rerender({ draft: "acme-two" })
    await act(async () => late.resolve({ kind: "went", made: "dux created it." }))
    expect(closed).toBe(false)
    expect(notifyError).not.toHaveBeenCalled()
    expect(notifyWarning).not.toHaveBeenCalled()
  })

  it("frees the dialog and passes the fault on when sending the request throws", async () => {
    const view = renderHook(() => useConfirmWait(true, "s1"))
    const fault = new TypeError("a fault in the app")
    let thrown: unknown = null
    await act(async () => {
      await view.result.current.confirm(() => Promise.reject(fault)).catch((e: unknown) => (thrown = e))
    })
    expect(thrown).toBe(fault)
    expect(view.result.current.pending).toBe(false)
  })

  // Closing alone would look like the change went.
  it.each([false, true])("closes, and says the target is gone in a notice, when dux no longer knows it (left: %s)", async (left) => {
    const gone: ConfirmAnswer = {
      kind: "gone",
      message: ["The tab ", chip("Claude"), " no longer exists, so nothing was done."],
    }
    const { closes } = await answered(gone, { left })
    expect(closes).toBe(!left)
    expect(notifyWarning).toHaveBeenCalledTimes(1)
    expect(notifyWarning).toHaveBeenCalledWith(gone.kind === "gone" ? gone.message : null)
    expect(notifyError).not.toHaveBeenCalled()
  })
})
