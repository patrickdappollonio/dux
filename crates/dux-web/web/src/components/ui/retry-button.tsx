import * as React from "react"
import { RotateCw, TriangleAlert } from "lucide-react"
import type { Button as ButtonPrimitive } from "@base-ui/react/button"

import { ErrorLine } from "@/components/ErrorLine"
import { ActionButton, type ListRow } from "@/components/ui/action-button"
import { Button } from "@/components/ui/button"
import { ListLine } from "@/components/ui/empty"

/** Presentation preset for RetryButton: pane/list (default), list row (row),
 * compact control in a row's cell (cell), a file tree's whole row (treeRow), or gate screen (page). */
export type RetryButtonSize = "default" | "row" | "cell" | "treeRow" | "page"

type OwnSize = Exclude<RetryButtonSize, "cell" | "treeRow">

const SIZE: Record<OwnSize, { variant: "outline"; className: string }> = {
  default: { variant: "outline", className: "max-md:min-h-10 pointer-coarse:min-h-10" },
  row: { variant: "outline", className: "h-8 max-md:h-11 pointer-coarse:min-h-11" },
  page: { variant: "outline", className: "h-10" },
}

/** A tree's row is the button, so it takes the row's height and indent. */
type Placement =
  | { size?: Exclude<RetryButtonSize, "treeRow">; listRow?: undefined }
  | { size: "treeRow"; listRow: ListRow }

export type RetryButtonProps = Omit<
  ButtonPrimitive.Props,
  "children" | "className" | "style" | "type" | "render" | "nativeButton"
> &
  Placement & {
    onRetry: (event: React.MouseEvent<HTMLButtonElement>) => void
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
  listRow,
  label = "Retry",
  warning = false,
  onClick,
  ...buttonProps
}: RetryButtonProps) {
  const Icon = warning ? TriangleAlert : RotateCw
  const press = (event: React.MouseEvent<HTMLButtonElement>) => {
    onClick?.(event as Parameters<NonNullable<typeof onClick>>[0])
    onRetry(event)
  }
  if (size === "cell" || size === "treeRow") {
    const placement = listRow === undefined ? ({ size: "sm" } as const) : ({ size: "sm", listRow } as const)
    return (
      <ActionButton {...buttonProps} {...placement} purpose="standard" icon={Icon} onClick={press}>
        {label}
      </ActionButton>
    )
  }
  const { variant, className } = SIZE[size]
  return (
    <Button
      {...buttonProps}
      type="button"
      variant={variant}
      className={className}
      onClick={press}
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
