import { Lock } from "lucide-react"

import { Notice } from "@/components/Notice"

export function EditorReadOnlyBanner({ reason }: { reason: string }) {
  return (
    <Notice shape="strip" tone="warning" icon={Lock}>
      {reason}
    </Notice>
  )
}
