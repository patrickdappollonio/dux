import { ChevronLeft, GitPullRequest, Settings } from "lucide-react"
import { Suspense, useState, type ReactElement } from "react"

import { RouteNotFoundScreen } from "@/components/RouteNotFoundScreen"
import { LauncherCorner } from "@/components/LauncherCorner"
import { AppMenuSheet } from "@/components/AppMenuSheet"
import { ChangedFiles } from "@/components/ChangedFiles"
import { ChunkBoundary } from "@/components/ChunkBoundary"
import { ClosingTerminalCard } from "@/components/ClosingCard"
import { LazyTerminalPane } from "@/components/LazyTerminalPane"
import { ConnDot } from "@/components/ConnDot"
import { AgentTabsStrip } from "@/components/AgentTabsStrip"
import { DockStrip } from "@/components/DockStrip"
import { TerminalRowStrip } from "@/components/TerminalRowStrip"
import { useTerminalRow } from "@/hooks/use-terminal-row"
import { closingTerminalOf } from "@/lib/closing"
import { FlatAgentList } from "@/components/FlatAgentList"
import { HeaderChipGlyph } from "@/components/headerChipGlyphs"
import { FlapToggle, MobileActionFlap } from "@/components/MobileActionFlap"
import { PhoneAgentStack } from "@/components/PhoneAgentStack"
import { agentStackModel } from "@/components/agentStackModel"
import { PrListMenuItems } from "@/components/PrListMenu"
import type { PaneMenuSubject } from "@/components/PaneMenu"
import { TheaterChrome } from "@/components/TheaterChrome"
import { TheaterPill } from "@/components/TheaterPill"
import { ActionButton } from "@/components/ui/action-button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { useTheaterFlight } from "@/hooks/use-theater-flight"
import { useChromeGesture } from "@/hooks/use-theater"
import {
  agentRowKey,
  useAgentRowWatch,
  usePaneCoverKnown,
  usePaneCoverOwned,
} from "@/lib/paneCover"
import { topChromeHidden } from "@/lib/theater"
import { flapMounted, flapVisible, flightAtRest, pillMounted } from "@/lib/theaterFlight"
import { readStackMemory } from "@/lib/stackMemory"
import { directoryChip, mobileHeaderLanes } from "@/lib/headerSubject"
import { providerMarkForShownTab, type ProviderMark } from "@/lib/providerMark"
import { resolveInstanceTitle } from "@/lib/instanceTitle"
import {
  navigateUp,
  openPullRequests,
  refreshPullRequests,
  selectSession,
  selectTerminal,
  toggleHideFinishedPullRequests,
  useDux,
  useDuxSelector,
} from "@/lib/store"
import {
  prAriaLabel,
  prIconClass,
  prIconHoverClass,
  sessionPrs,
} from "@/lib/pr"
import type { SelectedTarget, TerminalOwnerRef } from "@/lib/store"
import type { AgentTabView, SessionView } from "@/lib/types"
import { matchOwner } from "@/lib/terminalOwner"
import { terminalsForOwner, terminalTitle } from "@/lib/terminals"
import { cn } from "@/lib/utils"
import {
  folderWorkspace,
  sessionLabel,
  workspaceBranchName,
  workspaceProjectId,
} from "@/lib/agentWorkspace"

function HomeScreen() {
  const { bootstrap } = useDux()
  const [menuOpen, setMenuOpen] = useState(false)
  const instanceTitle = resolveInstanceTitle(bootstrap?.title)

  return (
    <div className="flex h-full min-h-0 flex-col overflow-hidden">
      <header data-toast-clear className="flex shrink-0 items-center gap-2 border-b px-3 py-3">
        <span className="relative shrink-0">
          <img src="/dux-logo.png" alt="dux" className="size-8 rounded-lg" />
          <ConnDot className="absolute -right-0.5 -bottom-0.5 ring-2 ring-background" />
        </span>
        <div className="flex min-w-0 flex-1 flex-col gap-0.5 leading-none">
          <span className="truncate font-semibold">{instanceTitle}</span>
          <span className="text-sm text-muted-foreground">agent sessions</span>
        </div>
        <ActionButton purpose="standard" size="xl" icon={Settings} iconOnly onClick={() => setMenuOpen(true)}>
          Menu
        </ActionButton>
      </header>
      <AppMenuSheet open={menuOpen} onOpenChange={setMenuOpen} />

      <FlatAgentList
        handlers={{
          onSelectSession: selectSession,
          onSelectTerminal: selectTerminal,
        }}
      />

      <div className="flex shrink-0 items-center border-t p-3">
        <LauncherCorner className="flex-1" />
      </div>
    </div>
  )
}

function AgentlessTerminalScreen({
  owner,
  terminalId,
  primary,
}: {
  owner: TerminalOwnerRef
  terminalId: string
  primary: string
}) {
  const duxState = useDux()
  const { spine } = duxState
  const ownedTerminals = terminalsForOwner(spine?.terminals ?? [], owner)
  const terminal = ownedTerminals.find((t) => t.id === terminalId)
  // Full-pane covers withhold the theater pill, so they force the header back.
  const coverOwnsPane = usePaneCoverOwned(terminalId)
  const chromeHidden = topChromeHidden({
    theater: duxState.theater,
    coverOwnsPane,
  })
  // Armed on the pane's first published verdict: this screen mounts before the
  // lazy pane resolves, and that first answer is initial state, not a change.
  useChromeGesture(chromeHidden, usePaneCoverKnown(terminalId))
  const flight = useTheaterFlight(coverOwnsPane)
  const target: SelectedTarget = { kind: "terminal", terminalId, owner }
  const subject: PaneMenuSubject = { kind: "terminal", terminalId, owner }
  const row = useTerminalRow(terminalId)
  // A row's tab a person closed shows its card in the pane, never a screen.
  const closing = closingTerminalOf(spine, terminalId)
  return (
    <div data-debug-box="pane-screen" className="flex h-full min-h-0 flex-col overflow-hidden">
      <TheaterChrome hidden={chromeHidden}>
        <header data-toast-clear className="flex h-11 shrink-0 items-center gap-2 border-b px-3">
          {/* Up to the hub, by name: a relative history step walks out of the
            * app whenever this screen is the entry the browser opened on. */}
          <ActionButton purpose="quiet" size="xl" icon={ChevronLeft} iconOnly onClick={() => navigateUp()}>
            Back
          </ActionButton>
          <div className="flex min-w-0 flex-1 items-baseline gap-1.5 text-sm">
            <span className="truncate font-semibold">{primary}</span>
            <span className="truncate text-muted-foreground">
              {terminal ? terminalTitle(terminal, ownedTerminals) : "Terminal"}
            </span>
          </div>
          <FlapToggle still={!chromeHidden && flightAtRest(flight)} />
        </header>
        {row === null ? null : (
          <TerminalRowStrip
            rowId={row.rowId}
            owner={owner}
            tabs={row.tabs}
            closing={row.closing}
            activeTerminal={terminalId}
            maxTabs={duxState.bootstrap?.agent_tabs_max}
            unlisted={row.unlisted}
          />
        )}
      </TheaterChrome>
      <div className="relative min-h-0 flex-1">
        {/* Sibling of the pane rather than its overlay so full-pane covers do not hide it. */}
        {flapMounted(flight) ? (
          <MobileActionFlap
            target={target}
            subject={subject}
            band={row === null ? "plain" : "strip"}
            hidden={!flapVisible(flight)}
            moving={!flightAtRest(flight)}
          />
        ) : null}
        {closing !== undefined ? (
          <ClosingTerminalCard
            terminal={closing}
            row={{ terminalId }}
            overlay={
              pillMounted(flight) ? (
                <TheaterPill target={target} session={undefined} flight={flight} />
              ) : null
            }
          />
        ) : (
          <ChunkBoundary area="pane" resetKey={terminalId}>
            <Suspense fallback={null}>
              <LazyTerminalPane
                key={terminalId}
                kind="terminal"
                id={terminalId}
                owner={owner}
                overlay={
                  pillMounted(flight) ? (
                    <TheaterPill
                      target={target}
                      session={undefined}
                      flight={flight}
                    />
                  ) : null
                }
              />
            </Suspense>
          </ChunkBoundary>
        )}
      </div>
    </div>
  )
}

function ProjectTerminalScreen({
  owner,
  terminalId,
}: {
  owner: Extract<TerminalOwnerRef, { kind: "project" }>
  terminalId: string
}) {
  const { spine } = useDux()
  const project = spine?.projects.find((p) => p.id === owner.projectId)
  if (!project) return <HomeScreen />
  return (
    <AgentlessTerminalScreen
      owner={owner}
      terminalId={terminalId}
      primary={project.name}
    />
  )
}

function StandaloneTerminalScreen({
  owner,
  terminalId,
}: {
  owner: Extract<TerminalOwnerRef, { kind: "standalone" }>
  terminalId: string
}) {
  const { spine } = useDux()
  const terminal = spine?.terminals.find((t) => t.id === terminalId)
  const cwd =
    terminal?.owner.kind === "standalone" ? terminal.owner.cwd_label : null
  return (
    <AgentlessTerminalScreen
      owner={owner}
      terminalId={terminalId}
      primary={cwd ? directoryChip(cwd).value : "Standalone terminal"}
    />
  )
}

function MobileHeaderLanes({
  session,
  provider,
  projectName,
  assistantMark,
}: {
  session: SessionView
  provider: string
  projectName?: string | null
  assistantMark: ProviderMark | null
}) {
  const { lead, rest } = mobileHeaderLanes({
    name: sessionLabel(session),
    provider,
    projectName,
    folderLabel: folderWorkspace(session.workspace)?.folder_label,
    branchName: workspaceBranchName(session.workspace),
  })
  return (
    <>
      <div className="flex min-w-0 items-center gap-1.5">
        <HeaderChipGlyph
          kind={lead.kind}
          className="size-3.5 shrink-0 text-muted-foreground"
        />
        <span className="truncate text-sm leading-tight font-medium">
          {lead.value}
        </span>
      </div>
      <div className="flex min-w-0 items-center gap-2.5 text-[11px] leading-tight text-muted-foreground">
        {rest.map((chip) => {
          return (
            <span key={chip.kind} className="flex min-w-0 items-center gap-1">
              <HeaderChipGlyph
                kind={chip.kind}
                mark={assistantMark}
                className="size-3 shrink-0"
              />
              <span className="truncate">{chip.value}</span>
            </span>
          )
        })}
      </div>
    </>
  )
}

function terminalOwnerScreen(target: SelectedTarget | null): ReactElement | null {
  if (target?.kind !== "terminal") return null

  return matchOwner<ReactElement | null>(target.owner, {
    session: () => null,
    project: (owner) => (
      <ProjectTerminalScreen owner={owner} terminalId={target.terminalId} />
    ),
    standalone: (owner) => (
      <StandaloneTerminalScreen owner={owner} terminalId={target.terminalId} />
    ),
  })
}

interface TerminalHeaderProps {
  session: SessionView
  focusedTab: AgentTabView | undefined
  projectName: string | undefined
  assistantMark: ProviderMark | null
  flapToggleStill: boolean
}

function TerminalHeader({
  session,
  focusedTab,
  projectName,
  assistantMark,
  flapToggleStill,
}: TerminalHeaderProps) {
  return (
    <header data-toast-clear className="flex h-11 shrink-0 items-center gap-2 border-b px-3">
      <ActionButton purpose="quiet" size="xl" icon={ChevronLeft} iconOnly onClick={() => navigateUp()}>
        Back
      </ActionButton>
      <div className="min-w-0 flex-1">
        <MobileHeaderLanes
          session={session}
          provider={focusedTab?.provider ?? session.provider}
          projectName={projectName}
          assistantMark={assistantMark}
        />
      </div>
      {session.pr ? <HeaderPrChip session={session} /> : null}
      <FlapToggle still={flapToggleStill} />
    </header>
  )
}

function HeaderPrChip({ session }: { session: SessionView }) {
  const finishedHidden = useDuxSelector(
    (s) => s.bootstrap?.hide_finished_pull_requests ?? false,
  )
  const shown = session.pr!
  const prs = sessionPrs(session)
  const chipClass = cn(
    "inline-flex h-10 min-w-10 w-auto shrink-0 items-center justify-center gap-1 rounded-md px-2 transition-colors",
    prIconClass(shown.state),
    prIconHoverClass(shown.state),
  )
  const face = (
    <>
      <GitPullRequest className="size-4 shrink-0" />
      <span className="text-xs font-medium tabular-nums">
        #{shown.number}
        {prs.length > 1 ? ` +${prs.length - 1}` : null}
      </span>
    </>
  )
  // Always the menu, a lone pull request included: it holds the refresh and the
  // way to turn the hiding off, and its first row opens the pull request.
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <button
            type="button"
            aria-label={
              prs.length > 1
                ? `${prAriaLabel(shown.number, shown.state)}, and ${prs.length - 1} more`
                : prAriaLabel(shown.number, shown.state)
            }
            className={chipClass}
          />
        }
      >
        {face}
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end">
        <PrListMenuItems
          prs={prs}
          onManage={() => openPullRequests(session.id)}
          finished={{ hidden: finishedHidden, onToggle: toggleHideFinishedPullRequests }}
          onRefresh={() => refreshPullRequests(session.id)}
        />
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

// Kept stateless so AgentlessTerminalScreen and AgentTerminalScreen each own one flight hook.
function TerminalScreen() {
  const { spine, selectedSessionId, selectedTarget } = useDux()
  const ownerScreen = terminalOwnerScreen(selectedTarget)
  if (ownerScreen) return ownerScreen

  const session = spine?.sessions.find((item) => item.id === selectedSessionId)
  if (!selectedTarget || !session) return <HomeScreen />
  return <AgentTerminalScreen session={session} target={selectedTarget} />
}

function AgentTerminalScreen({
  session,
  target: selectedTarget,
}: {
  session: SessionView
  target: SelectedTarget
}) {
  const duxState = useDux()
  const { spine, bootstrap, terminalEpoch } = duxState

  const model = agentStackModel({
    target: selectedTarget,
    session,
    terminals: spine?.terminals ?? [],
    closingTerminals: spine?.closing_terminals,
    stackLayouts: duxState.stackLayouts,
    stackTerminals: duxState.stackTerminals,
    stackTabs: duxState.stackTabs,
    memory: readStackMemory(session.id),
    startedDormantTabs: duxState.startedDormantTabs,
    pendingSlotTab: duxState.pendingSlotTab,
    endedInViewTab: duxState.endedInViewTab,
    pendingTerminalOrder: duxState.pendingTerminalOrder,
    alwaysShowTabStrip: bootstrap?.always_show_tab_strip ?? false,
    theater: duxState.theater,
    surface: "phone",
  })
  const shownId =
    model.view === "terminals" && model.activeTerminal !== null
      ? model.activeTerminal
      : model.tabId
  // Row key ensures a row-level take-over card still brings the header back over a dormant tab.
  const coverOwnsPane = usePaneCoverOwned(shownId, agentRowKey(session.id))
  const chromeHidden = topChromeHidden({
    theater: duxState.theater,
    coverOwnsPane,
  })
  // See the sibling screen: the pane's first verdict is initial state, because
  // this screen is on screen before the lazy pane it reads has resolved.
  useChromeGesture(chromeHidden, usePaneCoverKnown(shownId))
  const flight = useTheaterFlight(coverOwnsPane)
  const projectName = spine?.projects.find(
    (project) => project.id === workspaceProjectId(session.workspace),
  )?.name
  const assistantMark = providerMarkForShownTab(
    bootstrap?.provider_drop_paste,
    session,
    model.tab,
    duxState.pendingSlotTab,
  )
  // Watchers under a take-over card see only the agent strip, hiding dock terminals.
  const watching = useAgentRowWatch(session.id).watched
  const agentStrip = (
    <AgentTabsStrip
      session={session}
      activeTabId={model.tabId}
      maxTabs={bootstrap?.agent_tabs_max}
    />
  )
  const strip = watching ? (
    model.agentStripShown ? agentStrip : null
  ) : !model.stripsShown ? null : model.view === "agent" ? (
    agentStrip
  ) : (
    <DockStrip
      sessionId={session.id}
      terminals={model.dock}
      closing={model.dockClosing}
      activeTerminal={model.activeTerminal ?? model.closingTerminal?.id ?? null}
      unlisted={model.unlistedTerminal}
    />
  )

  return (
    <div data-debug-box="pane-screen" className="flex h-full min-h-0 flex-col overflow-hidden">
      <TheaterChrome hidden={chromeHidden}>
        <TerminalHeader
          session={session}
          focusedTab={model.tab}
          projectName={projectName}
          assistantMark={assistantMark}
          flapToggleStill={!chromeHidden && flightAtRest(flight)}
        />
        {strip}
      </TheaterChrome>
      <div className="relative min-h-0 flex-1">
        {/* Sibling of the stack rather than its overlay so full-pane covers do not hide it. */}
        {flapMounted(flight) ? (
          <MobileActionFlap
            target={selectedTarget}
            subject={{ kind: "agent", session }}
            band={strip !== null ? "strip" : "plain"}
            hidden={!flapVisible(flight)}
            moving={!flightAtRest(flight)}
          />
        ) : null}
        <PhoneAgentStack
          model={model}
          terminalEpoch={terminalEpoch}
          overlay={
            pillMounted(flight) ? (
              <TheaterPill
                target={selectedTarget}
                session={session}
                flight={flight}
              />
            ) : null
          }
        />
      </div>
    </div>
  )
}

function ChangesScreen() {
  return (
    <div className="flex h-full min-h-0 flex-col overflow-hidden">
      <header data-toast-clear className="flex h-12 shrink-0 items-center gap-2 border-b px-3">
        {/* Up from changes is the agent it belongs to, not a history step: a
          * deep link straight to the changes screen pushed nothing. */}
        <ActionButton purpose="quiet" size="xl" icon={ChevronLeft} iconOnly onClick={() => navigateUp()}>
          Back
        </ActionButton>
        <span className="text-sm font-medium">Changes</span>
      </header>
      <div className="min-h-0 flex-1">
        <ChangedFiles />
      </div>
    </div>
  )
}

export function MobileShell() {
  const { mobileScreen, routeNotFound } = useDux()

  if (routeNotFound) return <RouteNotFoundScreen missing={routeNotFound} />
  if (mobileScreen === "terminal") return <TerminalScreen />
  if (mobileScreen === "changes") return <ChangesScreen />
  return <HomeScreen />
}
