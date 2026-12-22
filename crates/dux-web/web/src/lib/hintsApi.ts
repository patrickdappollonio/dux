// dux keeps how often each teaching hint was shown, so the count holds across
// reloads, browsers and devices.
import { bodyOr, jsonBodyOr, plainError, send } from "./reply"

/** Every toast that only teaches a gesture, by dux's name for it; a test holds
 * this list to `crates/dux-core/tests/fixtures/teaching_hints.json`. */
export const TEACHING_HINTS = ["mouse_capture", "link_forward", "theater_pill_grip"] as const

/** A toast that only teaches a gesture, as dux names it. */
export type TeachingHint = (typeof TEACHING_HINTS)[number]

export const hintsApi = {
  /** Whether `hint` may show now; dux counts a yes as a showing. */
  claim: async (hint: TeachingHint): Promise<boolean> => {
    const outcome = await send<{ show?: unknown }>("POST", "/api/v1/hints/claim", {
      change: true,
      json: { hint },
    })
    return jsonBodyOr(outcome, plainError).show === true
  },

  /** Forgets every hint's count, so each shows again from the start. */
  reset: async (): Promise<void> => {
    const outcome = await send("POST", "/api/v1/hints/reset", { change: true, json: {} })
    bodyOr(outcome, plainError)
  },
}
