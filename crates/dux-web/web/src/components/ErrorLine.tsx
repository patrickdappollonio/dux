import { CircleAlert } from "lucide-react"
import type { ReactNode } from "react"

import { Notice } from "@/components/Notice"

// "alert" interrupts for action results; "silent" omits live regions (pair with
// aria-describedby on live validation, or when a toast already announced it).
export type ErrorLineAnnounce = "alert" | "silent"
// "sentence" is a red line, for a field's own message; "block" is a danger
// notice box with an icon, for a request dux refused or failed; "log" keeps a
// parser's lines in monospace.
export type ErrorLineShape = "sentence" | "block" | "log"
// The block keeps the notice's own size.
export type ErrorLineSize = "sm" | "xs"

export function ErrorLine({
  children,
  announce = "alert",
  shape = "sentence",
  size = "sm",
  id,
  ...testing
}: {
  children?: ReactNode
  announce?: ErrorLineAnnounce
  shape?: ErrorLineShape
  size?: ErrorLineSize
  id?: string
  "data-testid"?: string
}) {
  if (isEmpty(children)) return null
  if (shape === "block") {
    return (
      <Notice
        {...testing}
        id={id}
        shape="box"
        tone="danger"
        icon={CircleAlert}
        announce={announce === "alert" ? "alert" : "static"}
      >
        <div className="wrap-break-word">{children}</div>
      </Notice>
    )
  }
  const text = size === "xs" ? "text-xs" : "text-sm"
  return (
    <p
      {...testing}
      id={id}
      role={announce === "alert" ? "alert" : undefined}
      className={
        shape === "log"
          ? `max-h-24 overflow-y-auto font-mono ${text} break-words whitespace-pre-wrap text-destructive`
          : `${text} text-destructive`
      }
    >
      {children}
    </p>
  )
}

function isEmpty(children: ReactNode): boolean {
  if (Array.isArray(children)) return children.every(isEmpty)
  return children == null || children === false || children === ""
}
