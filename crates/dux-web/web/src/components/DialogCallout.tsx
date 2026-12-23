import { TriangleAlert } from "lucide-react"
import type { ReactNode } from "react"

import { Notice } from "@/components/Notice"
import { cn } from "@/lib/utils"

// "destroys" is red, for what a confirm loses for good; "caution" is yellow,
// for a caution or a refusal that loses nothing.
export type DialogCalloutKind = "destroys" | "caution"
// What a screen reader hears before the sentence, so the kinds differ without
// colour; each holds for every use of its kind.
const SPOKEN_KIND: Record<DialogCalloutKind, string> = {
  destroys: "Danger: ",
  caution: "Caution: ",
}
// The colour of a lead sentence, the same as its kind's icon.
const LEAD_COLOUR: Record<DialogCalloutKind, string> = {
  destroys: "text-destructive",
  caution: "text-dux-warning",
}
// "standing" is a note: the statement is there when the dialog opens, which
// announces it. "alert" is for words that appear after the user acted.
export type DialogCalloutAnnounce = "standing" | "alert"

/** A dialog's statement about the whole action: what it destroys, what holds
 * it back. One per kind in a dialog, with its sentences inside it, and a lead
 * sentence first when one sentence is the point. A field's
 * own message stays with its field (`ErrorLine`); a refusal after a press is
 * `ConfirmRefusal`. */
export function DialogCallout({
  kind,
  announce = "standing",
  lead,
  children,
  ...testing
}: {
  kind: DialogCalloutKind
  announce?: DialogCalloutAnnounce
  /** The first sentence, bold and in the kind's colour. */
  lead?: ReactNode
  children: ReactNode
  "data-testid"?: string
}) {
  return (
    <Notice
      {...testing}
      shape="box"
      tone={kind === "destroys" ? "danger" : "warning"}
      icon={TriangleAlert}
      announce={announce === "alert" ? "alert" : "static"}
    >
      <div className="wrap-break-word [&>p+p]:mt-1.5">
        <span className="sr-only">{SPOKEN_KIND[kind]}</span>
        {lead != null ? (
          <p>
            <strong className={cn("font-semibold", LEAD_COLOUR[kind])}>{lead}</strong>
          </p>
        ) : null}
        {children}
      </div>
    </Notice>
  )
}
