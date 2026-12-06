import { fireEvent, screen } from "@testing-library/react"
import { expect, vi, type Mock } from "vitest"

import type { ConfirmAnswer } from "@/lib/store"

export function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((r) => {
    resolve = r
  })
  return { promise, resolve }
}

const REFUSAL = "dux refused this, and nothing was changed."

/** Presses a confirm dialog's button as a person does and holds dux's answer:
 * the button loads and takes no second press while Cancel stays, a refusal
 * keeps the dialog open with dux's sentence and the button free again, and the
 * next press that went closes it. */
export async function walkConfirmAnswers({
  confirm,
  send,
  closed,
}: {
  confirm: string
  send: Mock
  closed: Mock
}) {
  const held = deferred<ConfirmAnswer>()
  send.mockReturnValueOnce(held.promise)
  const button = await screen.findByRole("button", { name: confirm })
  fireEvent.click(button)
  expect(button.getAttribute("aria-busy")).toBe("true")
  expect(screen.getByRole("button", { name: "Cancel" }).hasAttribute("disabled")).toBe(false)
  fireEvent.click(button)
  expect(send).toHaveBeenCalledTimes(1)

  held.resolve({ kind: "refused", message: REFUSAL })
  expect(await screen.findByText(REFUSAL)).toBeTruthy()
  expect(closed).not.toHaveBeenCalled()
  const again = screen.getByRole("button", { name: confirm })
  expect(again.getAttribute("aria-busy")).toBeNull()

  send.mockResolvedValueOnce({ kind: "went" })
  fireEvent.click(again)
  expect(send).toHaveBeenCalledTimes(2)
  await vi.waitFor(() => expect(closed).toHaveBeenCalled())
}

/** Presses the confirm and lets dux answer that its target is gone: the dialog closes. */
export async function expectClosesWhenGone({
  confirm,
  send,
  closed,
}: {
  confirm: string
  send: Mock
  closed: Mock
}) {
  send.mockResolvedValueOnce({ kind: "gone" })
  fireEvent.click(await screen.findByRole("button", { name: confirm }))
  await vi.waitFor(() => expect(closed).toHaveBeenCalled())
}
