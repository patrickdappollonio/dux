import type * as React from "react"

import { ChangedFiles } from "@/components/ChangedFiles"
import { InsetHeader } from "@/components/InsetHeader"
import { AgentTabsStrip } from "@/components/AgentTabsStrip"
import { PrBanner } from "@/components/PrBanner"
import { AppSidebar } from "@/components/Sidebar"
import { SidebarInset, SidebarProvider } from "@/components/ui/sidebar"
import { sessionPrs } from "@/lib/pr"
import { useDux } from "@/lib/store"

import { StaticTerminal } from "./StaticTerminal"
import { focusedSessionId } from "./workspace"

// The homepage's web-UI figure: the app's own components from `crates/dux-web/web/src`,
// rendered to static HTML at build time against a fabricated workspace in the real
// store (`seed.ts`), with no client directive and zero JavaScript. `StaticTerminal`, a
// flex split and no `GlobalOverlays` stand in for the runtime-only parts of the real shell.
export function WebUIFigure() {
  const { spine, sidebarWidth } = useDux()
  const session = spine?.sessions.find((s) => s.id === focusedSessionId)

  return (
    <SidebarProvider
      style={{ "--sidebar-width": sidebarWidth } as React.CSSProperties}
      // The figure is a fixed still: no state changes, so the provider is told
      // the sidebar is open rather than left to manage it.
      open
    >
      <AppSidebar />
      {/* `h-svh` matches `App.tsx` exactly: the figure's document is sized to the
          iframe, so the frame IS the viewport. */}
      <SidebarInset className="flex h-svh min-h-0 flex-col overflow-hidden">
        <InsetHeader />
        <div className="flex min-h-0 flex-1">
          <div className="flex min-h-0 flex-[74] flex-col overflow-hidden">
            {session && sessionPrs(session).length > 0 ? (
              <PrBanner
                prs={sessionPrs(session)}
                cursor={null}
                onCursor={() => {}}
                onManage={() => {}}
                position="top"
              />
            ) : null}
            {session ? (
              <AgentTabsStrip
                session={session}
                activeTabId={focusedSessionId}
              />
            ) : null}
            <div className="min-h-0 flex-1 overflow-hidden">
              <StaticTerminal />
            </div>
          </div>
          <div className="min-h-0 flex-[26] overflow-hidden border-l">
            <ChangedFiles />
          </div>
        </div>
      </SidebarInset>
    </SidebarProvider>
  )
}
