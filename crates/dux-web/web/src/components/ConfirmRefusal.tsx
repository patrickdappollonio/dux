import { TriangleAlert } from "lucide-react"
import { renderNotice } from "@/components/renderNotice"

import { ErrorLine } from "@/components/ErrorLine"
import { Notice as NoticeBox } from "@/components/Notice"
import type { Notice } from "@/lib/notify"

/** Why a confirm dialog's change did not go, in dux's words with its names as
 * chips; the dialog is the one place it is said, so it is announced. */
export function ConfirmRefusal({ refusal }: { refusal: Notice | null }) {
  if (refusal === null) return null
  return <ErrorLine shape="block">{renderNotice(refusal)}</ErrorLine>
}

/** `ConfirmRefusal` for a dialog whose refusal can be a warning or ask for a
 * retry: those show as a warning box, the rest as the error block. */
export function ConfirmWaitRefusal({
  refusal,
  tone,
  retryable,
}: {
  refusal: Notice | null
  tone: "error" | "warning"
  retryable: boolean
}) {
  if (refusal !== null && (retryable || tone === "warning")) {
    return (
      <NoticeBox
        shape="box"
        tone="warning"
        icon={TriangleAlert}
        title={retryable ? "Try again in a moment" : undefined}
        announce="alert"
      >
        {renderNotice(refusal)}
      </NoticeBox>
    )
  }
  return <ConfirmRefusal refusal={refusal} />
}
