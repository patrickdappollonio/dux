// Raises the toasts that only teach a gesture: at most once per page load per
// hint, and only while dux says the hint has not used up `ui.hint_toast_limit`.
import { hintsApi, type TeachingHint } from "./hintsApi"
import { type Notice, notifyInfo } from "./notify"

const askedThisPage = new Set<TeachingHint>()

/** Whether this page has already raised `hint`, shown or not. */
export function hintAskedThisPage(hint: TeachingHint): boolean {
  return askedThisPage.has(hint)
}

/** Shows `message` unless this page already raised `hint` or dux says it has
 * shown enough; a hint dux cannot be asked about is not shown. */
export function raiseTeachingHint(hint: TeachingHint, message: Notice): void {
  if (askedThisPage.has(hint)) return
  askedThisPage.add(hint)
  hintsApi.claim(hint).then(
    (show) => {
      if (show) notifyInfo(message)
    },
    () => {},
  )
}

/** Lets every hint be raised again in this page load. */
export function forgetHintsAskedThisPage(): void {
  askedThisPage.clear()
}
