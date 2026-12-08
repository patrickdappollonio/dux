import { Settings } from "lucide-react"

import { HeaderButton } from "@/components/HeaderButton"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { appMenuModel, type AppMenuEntry } from "@/lib/appMenu"
import { hasSessionToEnd, useAuthPhase } from "@/lib/authGate"
import { useDux } from "@/lib/store"
import { useIsMobile, useLayoutChoice } from "@/hooks/use-mobile"

export function AppMenuEntries({ entries }: { entries: AppMenuEntry[] }) {
  return (
    <>
      {entries.map((entry) => {
        if (entry.kind === "separator") {
          return <DropdownMenuSeparator key={entry.id} />
        }
        if (entry.kind === "submenu") {
          const Icon = entry.icon
          return (
            <DropdownMenuSub key={entry.id}>
              <DropdownMenuSubTrigger>
                <Icon />
                {entry.title}
              </DropdownMenuSubTrigger>
              {/* Opens left because this menu sits on the app's right edge. */}
              <DropdownMenuSubContent side="left">
                <AppMenuEntries entries={entry.entries} />
              </DropdownMenuSubContent>
            </DropdownMenuSub>
          )
        }
        const Icon = entry.icon
        return (
          <DropdownMenuItem key={entry.id} onClick={entry.run}>
            <Icon />
            {entry.title}
          </DropdownMenuItem>
        )
      })}
    </>
  )
}

// Exported separately so theater's floating pill can render the same menu without the header button.
export function AppMenuBody() {
  const { bootstrap, spine, workspaceError } = useDux()
  const ghAvailable = bootstrap?.gh_available ?? false
  const githubIntegrationEnabled = bootstrap?.github_integration ?? false
  const canSignOut = hasSessionToEnd(useAuthPhase())
  const workspaceUnreachable = spine === null && (workspaceError ?? null) !== null
  const layout = {
    shown: useIsMobile() ? ("phone" as const) : ("computer" as const),
    choice: useLayoutChoice(),
  }
  return (
    <AppMenuEntries
      entries={appMenuModel({
        ghAvailable,
        githubIntegrationEnabled,
        canSignOut,
        layout,
        workspaceUnreachable,
      })}
    />
  )
}

export function AppMenu() {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={<HeaderButton icon={<Settings />} label="Settings" />}
      />
      <DropdownMenuContent align="end" side="bottom">
        <AppMenuBody />
      </DropdownMenuContent>
    </DropdownMenu>
  )
}
