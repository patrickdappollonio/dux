// dux keeps how often each teaching hint was shown, so the count holds across
// reloads, browsers and devices.
import { bodyOr, jsonBodyOr, plainError, send } from "./reply"

/** A toast that only teaches a gesture, as dux names it. */
export type TeachingHint = "mouse_capture" | "link_forward" | "theater_pill_grip"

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
