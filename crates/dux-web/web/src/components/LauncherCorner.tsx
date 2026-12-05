import { ChevronDown, Plus } from "lucide-react"
import { Fragment, useId } from "react"

import { Button } from "@/components/ui/button"
import { ButtonGroup, ButtonGroupSeparator } from "@/components/ui/button-group"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import {
  launcherCornerModel,
  newLauncherModel,
  selectAgentCount,
  selectGhAvailable,
  selectProjectCount,
  type NewLauncherRow,
} from "@/lib/creationMenus"
import { MenuItemReason } from "@/components/MenuReason"
import { useMenuReason, type MenuReasonHandle } from "@/hooks/use-menu-reason"
import { openAgentTerminalPicker, useDuxSelector } from "@/lib/store"
import { cn } from "@/lib/utils"

const NO_AGENTS_REASON =
  "There are no agents yet. Create an agent first, then open a terminal for it."

/** Split creation button shared by the desktop sidebar footer and mobile hub bar;
 * backed by the New dialog's model and subscribed only to its gating inputs. */
export function LauncherCorner({ className }: { className?: string }) {
  const ghAvailable = useDuxSelector(selectGhAvailable)
  const projectCount = useDuxSelector(selectProjectCount)
  const agentCount = useDuxSelector(selectAgentCount)
  const { primary, menu } = launcherCornerModel(
    newLauncherModel({ ghAvailable, projectCount, agentCount }),
  )
  const leadId = useId()
  const noAgents = useMenuReason(
    menu.some((group) => group.rows.some((row) => row.waitingFor === "agent"))
      ? NO_AGENTS_REASON
      : null,
  )
  return (
    // Desktop `size="sm"` (28px tall) is under the 40px floor because no control
    // sits above or below this footer; phone/coarse pointers expand to 44px.
    <ButtonGroup className={cn("w-full", className)}>
      <Button
        size="sm"
        className="min-w-0 flex-1 max-md:min-h-11 pointer-coarse:min-h-11"
        onClick={() => run(primary)}
      >
        <Plus />
        {primary.menuTitle}
      </Button>
      <ButtonGroupSeparator className="bg-primary-foreground/20" />
      <DropdownMenu>
        <DropdownMenuTrigger
          render={
            <Button
              size="sm"
              aria-label="More ways to start"
              className="w-8 px-0 max-md:min-h-11 max-md:w-11 pointer-coarse:min-h-11 pointer-coarse:w-11 [&[data-popup-open]>svg]:rotate-180"
            >
              <ChevronDown className="transition-transform motion-reduce:transition-none" />
            </Button>
          }
        />
        <DropdownMenuContent side="top" align="end" className="md:w-[min(23rem,calc(100vw-2rem))]">
          {menu.map((group, index) => (
            <Fragment key={group.id}>
              {index > 0 ? <DropdownMenuSeparator /> : null}
              <DropdownMenuGroup>
                <DropdownMenuLabel>{group.title}</DropdownMenuLabel>
                {group.lead ? (
                  <p id={leadId} className="px-1.5 pb-1 text-xs text-foreground">
                    {group.lead}
                  </p>
                ) : null}
                {group.rows.map((row) => (
                  <Fragment key={row.id}>
                    <LauncherMenuEntry row={row} leadId={leadId} noAgents={noAgents} />
                    {row.waitingFor === "agent" ? <MenuItemReason reason={noAgents} /> : null}
                  </Fragment>
                ))}
              </DropdownMenuGroup>
            </Fragment>
          ))}
        </DropdownMenuContent>
      </DropdownMenu>
    </ButtonGroup>
  )
}

function LauncherMenuEntry({
  row,
  leadId,
  noAgents,
}: {
  row: NewLauncherRow
  leadId: string
  noAgents: MenuReasonHandle
}) {
  const Icon = row.icon
  return (
    <DropdownMenuItem
      data-row-id={row.id}
      disabled={row.disabled}
      aria-describedby={
        row.waitingFor === "project"
          ? leadId
          : row.waitingFor === "agent"
            ? noAgents.describedBy
            : undefined
      }
      onClick={() => run(row)}
      className="items-start gap-2.5 py-1.5"
    >
      <Icon className="mt-0.5 text-muted-foreground" />
      <span className="flex min-w-0 flex-col gap-px">
        <span data-entry-title="" className="font-medium">
          {row.menuTitle}
        </span>
        <span className="text-xs text-muted-foreground">{row.summary}</span>
      </span>
    </DropdownMenuItem>
  )
}

function run(row: NewLauncherRow) {
  if (row.action.kind === "pick-agent") openAgentTerminalPicker()
  else row.action.run()
}
