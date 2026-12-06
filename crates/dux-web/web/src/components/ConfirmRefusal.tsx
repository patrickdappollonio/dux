import { ErrorLine } from "@/components/ErrorLine"
import type { Notice } from "@/lib/notify"
import { renderProse } from "@/lib/prose"

/** Why a confirm dialog's change did not go, in dux's words with its names as
 * chips; the dialog is the one place it is said, so it is announced. */
export function ConfirmRefusal({ refusal }: { refusal: Notice | null }) {
  if (refusal === null) return null
  return <ErrorLine shape="block">{typeof refusal === "string" ? refusal : renderProse(refusal)}</ErrorLine>
}
