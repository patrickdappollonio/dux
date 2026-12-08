import type { Notice } from "@/lib/notify"
import { renderProse } from "@/lib/prose"

/** A notice as it reads on screen: a plain string as is, a sentence with names as chips. */
export function renderNotice(notice: Notice) {
  return typeof notice === "string" ? notice : renderProse(notice)
}
