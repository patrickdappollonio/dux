import * as React from "react"
import { RotateCw, TriangleAlert } from "lucide-react"
import type { Button as ButtonPrimitive } from "@base-ui/react/button"

import { ErrorLine } from "@/components/ErrorLine"
import { TOUCH_HEIGHT } from "@/components/ui/action-button"
import { Button } from "@/components/ui/button"
import { ListLine } from "@/components/ui/empty"

/** Presentation preset for RetryButton: pane/list (default), list row (row),
 * compact control in a row's cell (cell), a file tree's row (treeRow), or gate screen (page). */
export type RetryButtonSize = "default" | "row" | "cell" | "treeRow" | "page"

const SIZE: Record<RetryButtonSize, { variant: "outline" | "ghost"; size?: "xs" | "sm"; className: string }> = {
  default: { variant: "outline", className: "max-md:min-h-10 pointer-coarse:min-h-10" },
  row: { variant: "outline", className: "h-8 max-md:h-11 pointer-coarse:min-h-11" },
  // The button family's standard look and touch floor.
  cell: { variant: "outline", size: "sm", className: TOUCH_HEIGHT },
  // 24px inside the tree's own row (28px, 32px under a finger), with no touch
  // floor of its own to outgrow it: the virtualized rows above and below are
  // the tree's other entries, and the row is the tree's touch size.
  treeRow: { variant: "outline", size: "xs", className: "" },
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
  const { variant, size: buttonSize, className } = SIZE[size]
  const Icon = warning ? TriangleAlert : RotateCw
  return (
    <Button
      {...buttonProps}
      type="button"
      variant={variant}
      size={buttonSize}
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
