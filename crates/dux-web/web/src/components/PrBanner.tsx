import { ChevronLeft, ChevronRight, GitPullRequest } from "lucide-react"

import { EllipsisMenuTrigger } from "@/components/EllipsisMenuTrigger"
import { BANNER_CONTROL_BOX, BANNER_STRIP_HEIGHT as STRIP_HEIGHT } from "@/components/ellipsisPlacements"
import { type FinishedPrsToggle, PrListMenuItems } from "@/components/PrListMenu"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { Button } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuContent,
} from "@/components/ui/dropdown-menu"
import {
  prBannerClass,
  prBannerLinkHoverClass,
  prCursorIndex,
  prKeyOf,
  prName,
  prStateLabel,
  stepPrIndex,
} from "@/lib/pr"
import { cn } from "@/lib/utils"
import type { PrKeyView, PrView } from "@/lib/types"

// One-line pull request strip with stepper and list menu; draws a border only
// on the terminal-facing edge to avoid doubling the adjacent header or bar border.
export function PrBanner({
  prs,
  cursor,
  onCursor,
  onManage,
  finished,
  position = "top",
}: {
  /** The agent's shown pull requests, in its order; never empty. */
  prs: PrView[]
  /** The pull request the user stepped to, or null for the first. */
  cursor: PrKeyView | null
  onCursor: (key: PrKeyView) => void
  /** Opens the Pull requests dialog. */
  onManage: () => void
  finished: FinishedPrsToggle
  position?: "top" | "bottom"
}) {
  const index = prCursorIndex(prs, cursor)
  const pr = prs[index]
  const state = prStateLabel(pr.state)
  const step = (dir: 1 | -1) => {
    const key = prKeyOf(prs[stepPrIndex(prs.length, index, dir)])
    if (key) onCursor(key)
  }
  const control = BANNER_CONTROL_BOX
  return (
    <div
      data-testid="pr-banner"
      // `box-content` keeps the edge border outside the height token, so the
      // link and the controls are the strip's full height and none spills.
      className={cn(
        "box-content flex shrink-0 items-center text-sm",
        STRIP_HEIGHT,
        position === "top" ? "border-b" : "border-t",
        prBannerClass(pr.state),
      )}
    >
      <a
        href={pr.url}
        target="_blank"
        rel="noopener noreferrer"
        className={cn(
          "flex min-w-0 flex-1 items-center gap-2 px-3 transition-colors",
          STRIP_HEIGHT,
          "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
          prBannerLinkHoverClass(pr.state),
        )}
      >
        <GitPullRequest className="size-4 shrink-0" />
        {/* Sans rather than mono so `#N` aligns vertically with the state and title under items-center. */}
        <span className="shrink-0 font-semibold">{prName(pr)}</span>
        <span className="shrink-0 capitalize opacity-80">{state}</span>
        {/* Tooltip wraps only the truncatable title; the PR number is already visible. */}
        <SimpleTooltip content={pr.title}>
          <span className="truncate text-foreground/80">{pr.title}</span>
        </SimpleTooltip>
      </a>
      <div className="flex shrink-0 items-center">
        {prs.length > 1 ? (
          <>
            <span
              className={cn(
                "flex items-center px-2 text-xs tabular-nums opacity-80",
                STRIP_HEIGHT,
              )}
            >
              {index + 1} of {prs.length}
            </span>
            <Button
              variant="ghost"
              size="icon"
              aria-label="Previous pull request"
              className={control}
              onClick={() => step(-1)}
            >
              <ChevronLeft />
            </Button>
            <Button
              variant="ghost"
              size="icon"
              aria-label="Next pull request"
              className={control}
              onClick={() => step(1)}
            >
              <ChevronRight />
            </Button>
          </>
        ) : null}
        <DropdownMenu>
          <EllipsisMenuTrigger placement="banner" aria-label="All pull requests" />
          <DropdownMenuContent
            align="end"
            alignOffset={8}
            side={position === "top" ? "bottom" : "top"}
            className="md:w-[min(27.5rem,calc(100vw-2rem))]"
          >
            <PrListMenuItems prs={prs} onManage={onManage} finished={finished} />
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
    </div>
  )
}
