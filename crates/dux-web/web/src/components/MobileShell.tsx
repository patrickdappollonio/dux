import { ChevronLeft, GitPullRequest, Settings } from "lucide-react"
import { Suspense, useState, type ReactElement } from "react"

import { RouteNotFoundScreen } from "@/components/RouteNotFoundScreen"
import { LauncherCorner } from "@/components/LauncherCorner"
import { AppMenuSheet } from "@/components/AppMenuSheet"
import { ChangedFiles } from "@/components/ChangedFiles"
import { ChunkBoundary } from "@/components/ChunkBoundary"
import { LazyTerminalPane } from "@/components/LazyTerminalPane"
import { ConnDot } from "@/components/ConnDot"
import { AgentTabsStrip } from "@/components/AgentTabsStrip"
import { DockStrip } from "@/components/DockStrip"
import { TerminalRowStrip } from "@/components/TerminalRowStrip"
import { useTerminalRow } from "@/hooks/use-terminal-row"
import { FlatAgentList } from "@/components/FlatAgentList"
import { HeaderChipGlyph } from "@/components/headerChipGlyphs"
import { FlapToggle, MobileActionFlap } from "@/components/MobileActionFlap"
import { PhoneAgentStack } from "@/components/PhoneAgentStack"
import { agentStackModel } from "@/components/agentStackModel"
import { PrListMenuItems } from "@/components/PrListMenu"
import type { PaneMenuSubject } from "@/components/PaneMenu"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { TheaterChrome } from "@/components/TheaterChrome"
import { TheaterPill } from "@/components/TheaterPill"
import { Button } from "@/components/ui/button"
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
import { mobileHeaderLanes } from "@/lib/headerSubject"
import { providerMarkForSession, type ProviderMark } from "@/lib/providerMark"
import { resolveInstanceTitle } from "@/lib/instanceTitle"
import {
  navigateUp,
  openPullRequests,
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
  prStateLabel,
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

// Tapping a session focuses it, and the screen is derived from the URL that
// selection writes, so there is no second navigation call to make.
function selectAndOpen(sessionId: string): void {
  selectSession(sessionId)
}

function selectTerminalAndOpen(
  terminalId: string,
  owner: TerminalOwnerRef,
): void {
  selectTerminal(terminalId, owner)
}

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
        <Button
          variant="outline"
          size="icon"
          className="size-11 shrink-0"
          aria-label="Menu"
          onClick={() => setMenuOpen(true)}
        >
          <Settings />
        </Button>
      </header>
      <AppMenuSheet open={menuOpen} onOpenChange={setMenuOpen} />

      <FlatAgentList
        handlers={{
          onSelectSession: selectAndOpen,
          onSelectTerminal: selectTerminalAndOpen,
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
  return (
    <div data-debug-box="pane-screen" className="flex h-full min-h-0 flex-col overflow-hidden">
      <TheaterChrome hidden={chromeHidden}>
        <header data-toast-clear className="flex h-11 shrink-0 items-center gap-2 border-b px-3">
          {/* Up to the hub, by name: a relative history step walks out of the
            * app whenever this screen is the entry the browser opened on. */}
          <Button
            variant="ghost"
            size="icon"
            className="size-10 shrink-0"
            aria-label="Back"
            onClick={() => navigateUp()}
          >
            <ChevronLeft />
          </Button>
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
      primary={cwd ?? "Standalone terminal"}
    />
  )
}

function MobileHeaderLanes({
  session,
  provider,
  projectName,
  agentMark,
}: {
  session: SessionView
  provider: string
  projectName?: string | null
  agentMark: ProviderMark | null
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
          mark={agentMark}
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
                mark={agentMark}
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
  agentMark: ProviderMark | null
  flapToggleStill: boolean
}

function TerminalHeader({
  session,
  focusedTab,
  projectName,
  agentMark,
  flapToggleStill,
}: TerminalHeaderProps) {
  return (
    <header data-toast-clear className="flex h-11 shrink-0 items-center gap-2 border-b px-3">
      <Button
        variant="ghost"
        size="lg"
        className="h-10 min-w-11 shrink-0"
        aria-label="Back"
        onClick={() => navigateUp()}
      >
        <ChevronLeft />
      </Button>
      <div className="min-w-0 flex-1">
        <MobileHeaderLanes
          session={session}
          provider={focusedTab?.provider ?? session.provider}
          projectName={projectName}
          agentMark={agentMark}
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
  // The sheet holds the way to turn the hiding off, so it stays reachable.
  if (prs.length > 1 || finishedHidden) {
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
          />
        </DropdownMenuContent>
      </DropdownMenu>
    )
  }
  return (
    <SimpleTooltip
      content={`#${shown.number} · ${prStateLabel(shown.state)} · ${shown.title}`}
    >
      <a
        href={shown.url}
        target="_blank"
        rel="noopener noreferrer"
        aria-label={prAriaLabel(shown.number, shown.state)}
        className={chipClass}
      >
        {face}
      </a>
    </SimpleTooltip>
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
  const agentMark = providerMarkForSession(
    bootstrap?.provider_drop_paste,
    session,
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
      activeTerminal={model.activeTerminal}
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
          agentMark={agentMark}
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
        <Button
          variant="ghost"
          size="icon"
          className="size-11 shrink-0"
          aria-label="Back"
          onClick={() => navigateUp()}
        >
          <ChevronLeft />
        </Button>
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
