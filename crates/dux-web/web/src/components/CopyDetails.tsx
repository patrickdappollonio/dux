import { useState } from "react"
import { CopyIcon } from "lucide-react"

import { ActionButton } from "@/components/ui/action-button"
import { copyToClipboard } from "@/lib/clipboard"
import { detailsOf, type Caught } from "@/lib/errorText"

// Renders a fragment (button + status span) so the caller's row lays out its children.
export function CopyDetails({ caught }: { caught: Caught }) {
  const [copy, setCopy] = useState<"idle" | "copied" | "failed">("idle")
  return (
    <>
      <ActionButton
        purpose="standard"
        size="xl"
        icon={CopyIcon}
        onClick={() => {
          void copyToClipboard(detailsOf(caught)).then((ok) =>
            setCopy(ok ? "copied" : "failed"),
          )
        }}
      >
        Copy details
      </ActionButton>
      <span role="status" className="text-sm text-muted-foreground">
        {copy === "copied"
          ? "Copied the error and where it happened."
          : copy === "failed"
            ? "Could not reach the clipboard; select the message above instead."
            : ""}
      </span>
    </>
  )
}
