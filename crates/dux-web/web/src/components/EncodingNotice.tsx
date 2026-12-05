import { CircleAlert } from "lucide-react"

import { Notice } from "@/components/Notice"
import type { EncodingNotice as EncodingNoticeData } from "@/lib/editorEncoding"
import { renderProse } from "@/lib/prose"

interface EncodingNoticeProps {
  notice: EncodingNoticeData
  onDismiss: () => void
}

export function EncodingNotice({ notice, onDismiss }: EncodingNoticeProps) {
  return (
    <Notice
      shape="strip"
      tone="warning"
      icon={CircleAlert}
      onDismiss={notice.dismissable ? onDismiss : undefined}
    >
      {renderProse(notice.message)}
    </Notice>
  )
}
