import { TriangleAlert } from "lucide-react"

import { CheckboxRow } from "@/components/CheckboxRow"
import { Notice } from "@/components/Notice"
import { type Prose, renderProse } from "@/lib/prose"

// Warns that pushes land on a review copy rather than the PR and asks for
// opt-in; omit `onAgreedChange` when no copy name is available.
export function ReviewCopyQuestion({
  warning,
  agreed,
  onAgreedChange,
}: {
  warning: Prose
  agreed?: boolean
  onAgreedChange?: (agreed: boolean) => void
}) {
  return (
    <>
      <Notice shape="box" tone="warning" emphasis="strong" announce="alert" icon={TriangleAlert}>
        {renderProse(warning)}
      </Notice>
      {onAgreedChange && (
        <CheckboxRow
          id="create-review-copy"
          checked={agreed ?? false}
          onCheckedChange={onAgreedChange}
        >
          Create a review copy
        </CheckboxRow>
      )}
    </>
  )
}
