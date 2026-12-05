import { useState } from "react"
import { ChevronLeft, ChevronRight } from "lucide-react"

import { Button } from "@/components/ui/button"
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from "@/components/ui/sheet"
import { appMenuModel, findSubmenu, type AppMenuEntry } from "@/lib/appMenu"
import { hasSessionToEnd, useAuthPhase } from "@/lib/authGate"
import { useDux } from "@/lib/store"
import { useIsMobile, useLayoutChoice } from "@/hooks/use-mobile"

function AppMenuRows({
  entries,
  onDrill,
  onRun,
}: {
  entries: AppMenuEntry[]
  onDrill: (id: string) => void
  onRun: (run: () => void) => void
}) {
  return (
    <div role="menu" className="flex flex-col pb-2">
      {entries.map((entry) => {
        if (entry.kind === "separator") {
          return <div key={entry.id} role="separator" className="my-1 h-px bg-border" />
        }
        const Icon = entry.icon
        const isSubmenu = entry.kind === "submenu"
        return (
          <button
            key={entry.id}
            type="button"
            role="menuitem"
            className="flex min-h-11 w-full items-center gap-3 px-4 text-left text-sm transition-colors hover:bg-accent focus-visible:bg-accent focus-visible:outline-none motion-reduce:transition-none"
            // Drill-down replaces this list rather than expanding inline, so aria-expanded stays false.
            aria-haspopup={isSubmenu ? "menu" : undefined}
            aria-expanded={isSubmenu ? false : undefined}
            onClick={() =>
              isSubmenu ? onDrill(entry.id) : onRun(entry.run)
            }
          >
            <Icon className="size-4 shrink-0" />
            <span className="flex-1">{entry.title}</span>
            {isSubmenu ? (
              <ChevronRight className="size-4 shrink-0 text-muted-foreground" />
            ) : null}
          </button>
        )
      })}
    </div>
  )
}

export function AppMenuSheet({
  open,
  onOpenChange,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
}) {
  const [drilled, setDrilled] = useState<string | null>(null)

  // Reset drill-down during render on open→closed so parent-driven closes
  // also reopen at the root without an extra effect pass.
  const [prevOpen, setPrevOpen] = useState(open)
  if (open !== prevOpen) {
    setPrevOpen(open)
    if (!open) setDrilled(null)
  }

  const { bootstrap } = useDux()
  const ghAvailable = bootstrap?.gh_available ?? false
  const githubIntegrationEnabled = bootstrap?.github_integration ?? false
  const canSignOut = hasSessionToEnd(useAuthPhase())
  const layout = {
    shown: useIsMobile() ? ("phone" as const) : ("computer" as const),
    choice: useLayoutChoice(),
  }

  const model = appMenuModel({ ghAvailable, githubIntegrationEnabled, canSignOut, layout })
  const submenu = drilled ? findSubmenu(model, drilled) : null
  const entries = submenu ? submenu.entries : model
  const title = submenu ? submenu.title : "Menu"

  return (
    <Sheet open={open} onOpenChange={onOpenChange}>
      <SheetContent side="bottom" className="max-h-[80vh] overflow-y-auto">
        <SheetHeader className="flex-row items-center gap-2 pb-0">
          {submenu ? (
            <Button
              variant="ghost"
              size="icon"
              aria-label="Back"
              className="size-11 shrink-0"
              onClick={() => setDrilled(null)}
            >
              <ChevronLeft />
            </Button>
          ) : null}
          <SheetTitle>{title}</SheetTitle>
          <SheetDescription className="sr-only">
            dux app menu: preferences, configuration, and agent-wide actions.
          </SheetDescription>
        </SheetHeader>
        <AppMenuRows
          entries={entries}
          onDrill={setDrilled}
          onRun={(run) => {
            run()
            onOpenChange(false)
          }}
        />
      </SheetContent>
    </Sheet>
  )
}
