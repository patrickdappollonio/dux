import type { ReactNode } from "react"

// "alert" interrupts for action results; "silent" omits live regions (pair with
// aria-describedby on live validation, or when a toast already announced it).
export type ErrorLineAnnounce = "alert" | "silent"
export type ErrorLineShape = "sentence" | "log"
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
