import { Eye, EyeOff, ExternalLink, GitBranch, GitPullRequest, RefreshCw } from "lucide-react"

import {
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
} from "@/components/ui/dropdown-menu"
import { formatRegularCount } from "@/lib/formatRegularCount"
import { MENU_GROUP_LABELS } from "@/lib/menuGroupLabels"
import { prIconClass, prName, prOrigin, prStateLabel } from "@/lib/pr"
import { cn } from "@/lib/utils"
import type { PrView } from "@/lib/types"

/** `ui.hide_finished_pull_requests` as the menu shows it, and its flip. */
export type FinishedPrsToggle = { hidden: boolean; onToggle: () => void }

// Shared pull-request menu items used by both the desktop banner dropdown and the phone chip sheet.
export function PrListMenuItems({
  prs,
  onManage,
  finished,
  onRefresh,
}: {
  prs: PrView[]
  onManage: () => void
  finished: FinishedPrsToggle
  /** Asks GitHub about this agent's pull requests now. */
  onRefresh: () => void
}) {
  return (
    <>
      <DropdownMenuGroup>
        <DropdownMenuLabel>
          {formatRegularCount(prs.length, "pull request")} on this agent
        </DropdownMenuLabel>
        {prs.map((pr) => (
          <PrListMenuRow key={pr.url} pr={pr} />
        ))}
      </DropdownMenuGroup>
      <DropdownMenuSeparator />
      <DropdownMenuGroup>
        <DropdownMenuLabel>{MENU_GROUP_LABELS.pullRequests}</DropdownMenuLabel>
        <DropdownMenuItem onClick={onManage}>
          <GitPullRequest />
          Pull requests…
        </DropdownMenuItem>
        <DropdownMenuItem onClick={finished.onToggle}>
          {finished.hidden ? <Eye /> : <EyeOff />}
          {finished.hidden ? "Show finished pull requests" : "Hide finished pull requests"}
        </DropdownMenuItem>
        <DropdownMenuItem onClick={onRefresh}>
          <RefreshCw />
          Refresh pull request information
        </DropdownMenuItem>
      </DropdownMenuGroup>
    </>
  )
}

function PrListMenuRow({ pr }: { pr: PrView }) {
  const tone = prIconClass(pr.state)
  const origin = prOrigin(pr)
  return (
    // A real anchor, so middle-click and ctrl/cmd-click keep their native
    // new-tab meaning.
    <DropdownMenuItem
      render={<a href={pr.url} target="_blank" rel="noopener noreferrer" />}
      className="items-center gap-2 py-1.5"
    >
      <GitPullRequest className={tone} />
      <span className="flex min-w-0 flex-1 flex-col">
        <span className="flex min-w-0 items-baseline gap-1.5">
          <span className={cn("shrink-0 font-semibold", tone)}>{prName(pr)}</span>
          <span className="truncate">{pr.title}</span>
        </span>
        <span className="flex min-w-0 items-center gap-1.5 text-xs text-muted-foreground">
          <span className={tone}>{prStateLabel(pr.state)}</span>
          {origin?.kind === "branch" ? (
            <>
              <span aria-hidden>•</span>
              <GitBranch className="size-3" />
              <span className="truncate">{origin.name}</span>
            </>
          ) : origin?.kind === "attached" ? (
            <>
              <span aria-hidden>•</span>
              <span>attached by you</span>
            </>
          ) : null}
        </span>
      </span>
      <ExternalLink className="text-muted-foreground" />
    </DropdownMenuItem>
  )
}
