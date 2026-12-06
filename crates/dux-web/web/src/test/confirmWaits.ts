import { act, fireEvent, screen } from "@testing-library/react"
import { expect, vi, type Mock } from "vitest"

import { chip } from "@/lib/prose"
import type { ConfirmAnswer } from "@/lib/store"
import { goneAnswer } from "@/test/duxAnswer"

export function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((r) => {
    resolve = r
  })
  return { promise, resolve }
}

const REFUSAL = ["dux refused ", chip("fix-auth"), ", and nothing was changed."]

/** Presses a confirm dialog's button as a person does and holds dux's answer:
 * the button loads and takes no second press while Cancel stays, a refusal
 * keeps the dialog open with dux's sentence, its name a chip, and the button
 * free again, and the next press that went closes it. */
export async function walkConfirmAnswers({
  confirm,
  send,
  closed,
  kept,
}: {
  confirm: string
  send: Mock
  closed: Mock
  /** Checks that what the person typed or chose is still there after a refusal. */
  kept?: () => void
}) {
  const held = deferred<ConfirmAnswer>()
  send.mockReturnValueOnce(held.promise)
  const button = await screen.findByRole("button", { name: confirm })
  fireEvent.click(button)
  expect(button.getAttribute("aria-busy")).toBe("true")
  expect(screen.getByRole("button", { name: "Cancel" }).hasAttribute("disabled")).toBe(false)
  fireEvent.click(button)
  expect(send).toHaveBeenCalledTimes(1)

  held.resolve({ kind: "refused", message: REFUSAL, notice: "error" })
  const said = await vi.waitFor(() => {
    const lines = screen
      .getAllByRole("alert")
      .filter((el) => el.textContent === "dux refused fix-auth, and nothing was changed.")
    expect(lines).toHaveLength(1)
    return lines[0]
  })
  expect(said.querySelector("code")?.textContent).toBe("fix-auth")
  expect(closed).not.toHaveBeenCalled()
  kept?.()
  const again = screen.getByRole("button", { name: confirm })
  expect(again.getAttribute("aria-busy")).toBeNull()

  send.mockResolvedValueOnce({ kind: "went" })
  fireEvent.click(again)
  expect(send).toHaveBeenCalledTimes(2)
  await vi.waitFor(() => expect(closed).toHaveBeenCalled())
}

/** Sends the request with Enter in `field` as a person does, drops the focus
 * to the page as a browser does when the field turns disabled, and has `answer`
 * free the dialog: focus is back in `field`. */
export async function walkFocusBack({
  field,
  send,
  answer,
}: {
  field: () => HTMLElement
  send: Mock
  answer: ConfirmAnswer
}) {
  const held = deferred<ConfirmAnswer>()
  send.mockReturnValueOnce(held.promise)
  await settleFirstFocus(field())
  const typed = field()
  act(() => typed.focus())
  expect(document.activeElement).toBe(typed)
  // Dropped as the press starts, before React disables the field: jsdom cannot
  // blur a disabled field, and a field's handler may stop the press there.
  let dropped = false
  const drop = () => {
    dropFocusUnheard(typed)
    dropped = true
  }
  window.addEventListener("keydown", drop, { once: true, capture: true })
  fireEvent.keyDown(typed, { key: "Enter" })
  expect(send).toHaveBeenCalledTimes(1)
  await vi.waitFor(() => expect(field().matches(":disabled")).toBe(true))
  expect(dropped).toBe(true)
  expect(document.activeElement).toBe(document.body)
  await act(async () => held.resolve(answer))
  await vi.waitFor(() => expect(document.activeElement).toBe(typed))
}

/** Waits for the dialog's own first focus, which lands in a later animation
 * frame and would otherwise pass for focus put back. */
export async function settleFirstFocus(inside: HTMLElement) {
  await vi.waitFor(() =>
    expect(inside.closest('[data-slot="dialog-content"]')?.contains(document.activeElement)).toBe(true),
  )
  await act(() => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))))
}

/** A browser moves the focus of a control that turns disabled to the page and
 * tells no one; jsdom keeps it there. */
export function dropFocusUnheard(el: HTMLElement) {
  const unheard = (event: Event) => event.stopImmediatePropagation()
  for (const type of ["blur", "focusout"]) window.addEventListener(type, unheard, true)
  el.blur()
  for (const type of ["blur", "focusout"]) window.removeEventListener(type, unheard, true)
}

/** Presses the confirm and has the app stop waiting for dux, which frees the
 * dialog; `change` then does what the person does in the freed dialog, and dux
 * answers late that it made the thing. The dialog closes only when `change`
 * left it holding what was sent. */
export async function walkLateMade({
  confirm,
  send,
  closed,
  change,
}: {
  confirm: string
  send: Mock
  closed: Mock
  change?: () => void | Promise<void>
}) {
  const late = deferred<ConfirmAnswer>()
  send.mockReturnValueOnce(Promise.resolve({ kind: "unanswered", later: late.promise }))
  fireEvent.click(await screen.findByRole("button", { name: confirm }))
  expect(send).toHaveBeenCalledTimes(1)
  await vi.waitFor(() =>
    expect(screen.getByRole("button", { name: confirm }).getAttribute("aria-busy")).toBeNull(),
  )
  await change?.()
  await act(async () => late.resolve({ kind: "went", made: "dux made it." }))
  if (change === undefined) await vi.waitFor(() => expect(closed).toHaveBeenCalledTimes(1))
  else expect(closed).not.toHaveBeenCalled()
}

/** Presses the confirm, sends through the real store function `real`, and has
 * dux answer the request to `route` that its `subject` is gone: the dialog closes. */
export async function expectClosesWhenGone({
  confirm,
  send,
  real,
  route,
  subject,
  closed,
}: {
  confirm: string
  send: Mock
  real: (...args: never[]) => Promise<ConfirmAnswer>
  route: string
  subject: string
  closed: Mock
}) {
  send.mockImplementationOnce(real)
  const fetchMock = vi.fn(async (input: unknown) => {
    if (!String(input).startsWith(route)) throw new Error("offline test")
    return goneAnswer(subject)
  })
  vi.stubGlobal("fetch", fetchMock)
  fireEvent.click(await screen.findByRole("button", { name: confirm }))
  await vi.waitFor(() => expect(closed).toHaveBeenCalled(), { timeout: 3000 })
  expect(fetchMock.mock.calls.some((call) => String(call[0]).startsWith(route))).toBe(true)
}
