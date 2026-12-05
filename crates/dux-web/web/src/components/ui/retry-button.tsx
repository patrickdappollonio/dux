import * as React from "react"
import { RotateCw, TriangleAlert } from "lucide-react"
import type { Button as ButtonPrimitive } from "@base-ui/react/button"

import { ErrorLine } from "@/components/ErrorLine"
import { Button } from "@/components/ui/button"
import { ListLine } from "@/components/ui/empty"

/** Presentation preset for RetryButton: pane/list (default), list row (row),
 * compact inline control (quiet), full tree-row fill (fill), or gate screen (page). */
export type RetryButtonSize = "default" | "row" | "quiet" | "fill" | "page"

const SIZE: Record<RetryButtonSize, { variant: "outline" | "ghost"; className: string }> = {
  default: { variant: "outline", className: "max-md:min-h-10 pointer-coarse:min-h-10" },
  row: { variant: "outline", className: "h-8 max-md:h-11 pointer-coarse:min-h-11" },
  quiet: {
    variant: "ghost",
    className: "h-7 px-2 text-xs text-muted-foreground max-md:min-h-11 pointer-coarse:min-h-11",
  },
  // Takes its height from the row it fills, which is the tree's own (32px
  // under a finger), so it has no touch floor of its own to outgrow it.
  fill: {
    variant: "ghost",
    className: "w-full justify-start gap-1 rounded px-1 font-normal text-muted-foreground [&_svg:not([class*='size-'])]:size-3.5",
  },
  page: { variant: "outline", className: "h-10" },
}

export interface RetryButtonProps
  extends Omit<ButtonPrimitive.Props, "children" | "className" | "type" | "render" | "nativeButton"> {
  onRetry: (event: React.MouseEvent<HTMLButtonElement>) => void
  size?: RetryButtonSize
  /** What the button says; "Retry" unless the place words it otherwise. */
  label?: string
  /** The warning sign in place of the retry icon, for a retry that is the only
   * sign something failed. */
  warning?: boolean
}

/** Repeats a failed load with the shared retry icon; forwards ref and wrapper
 * props (e.g. tooltip or menu triggers) so it works inside render= slots. */
export function RetryButton({
  onRetry,
  size = "default",
  label = "Retry",
  warning = false,
  onClick,
  ...buttonProps
}: RetryButtonProps) {
  const { variant, className } = SIZE[size]
  const Icon = warning ? TriangleAlert : RotateCw
  return (
    <Button
      {...buttonProps}
      type="button"
      variant={variant}
      className={className}
      onClick={(event) => {
        onClick?.(event)
        onRetry(event)
      }}
    >
      <Icon aria-hidden />
      {label}
    </Button>
  )
}

/** Error message paired with a RetryButton: "list" matches ListLine geometry
 * for list placeholders, and "center" fills a pane. */
export function FailedLoad({
  message,
  onRetry,
  layout,
}: {
  message: React.ReactNode
  onRetry: RetryButtonProps["onRetry"]
  layout: "list" | "center"
}) {
  const body = (
    <>
      <ErrorLine>{message}</ErrorLine>
      <RetryButton onRetry={onRetry} />
    </>
  )
  return layout === "list" ? (
    <ListLine>{body}</ListLine>
  ) : (
    <div className="flex h-full flex-col items-center justify-center gap-2 px-4 text-center">
      {body}
    </div>
  )
}
