import type { ModalCloseReason } from "./types"

/** Maps a base-ui close reason to a user close reason, or null for
 * non-user closes (imperative or unspecified). */
export function closeReasonFrom(reason: string): ModalCloseReason | null {
  switch (reason) {
    case "escape-key":
      return "escape"
    case "outside-press":
    case "focus-out":
      return "outside"
    case "close-press":
      return "close-control"
    default:
      return null
  }
}
