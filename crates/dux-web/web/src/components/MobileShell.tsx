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

// The hub: the shared flat agent list at touch size. Search and sort live in
// the list header; the launcher corner sits in the bottom bar, the same
// component and size tokens as the desktop sidebar's footer.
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

// The spoke for a terminal that is not session-owned: one identity crumb over
// the shared terminal. It has no agent, so its flap carries no changed-file
// count and its header no pull-request chip.
//
// Everything else is the agent screen's: the actions hang off the band as the
// flap, fly into the floating pill and back, and the `⋯` opens the terminal's
// own merged menu, leaving the header Back and the identity.
//
// Shared by the project-owned and standalone screens, which differ only in what
// the crumb says and what must exist for the screen to be valid; the wrappers
// below own that difference, so the spokes cannot drift in layout or targets.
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
  // This owner's own terminals, selected out of the flat collection by owner, so
  // the crumb still disambiguates against its true siblings.
  const ownedTerminals = terminalsForOwner(spine?.terminals ?? [], owner)
  const terminal = ownedTerminals.find((t) => t.id === terminalId)
  // On the phone shell the app header is the chrome stack theater takes away,
  // and theater is deliberately the only way to hide it: two flows for one
  // intent could disagree about what is on screen. Its one exception is a
  // full-pane cover, which withholds the pill and would otherwise leave this
  // screen with no way back at all. Desktop is untouched: it has Escape.
  const coverOwnsPane = usePaneCoverOwned(terminalId)
  const chromeHidden = topChromeHidden({
    theater: duxState.theater,
    coverOwnsPane,
  })
  // Armed on the pane's first published verdict: this screen mounts before the
  // lazy pane resolves, and that first answer is initial state, not a change.
  useChromeGesture(chromeHidden, usePaneCoverKnown(terminalId))
  // The one phase both clusters render from, so the handoff cannot land in the
  // gap between two controls each deciding for itself.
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
        {/* The flap is a sibling of the pane, not part of its overlay, which is
          * withheld while a full-pane cover owns the terminal; under such a
          * cover it rides the returned chrome, docked rather than half flown.
          * It hangs from the terminal row's strip, or from the plain band of a
          * terminal no row is known for. */}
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
              // The only chrome left in theater: everything else lives in the
              // header and the flap's dock, which the mode takes away. It is the
              // flap's own cluster in the air, carrying the terminal's menu.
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

// The project-owned spoke: the crumb is the project's name, and a project that
// is no longer in the workspace has no screen, so it lands home.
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

// The standalone spoke: the crumb is the directory the terminal opened in,
// `~`-shortened by the server, as its sidebar row says. There is no owner that
// could go missing, so nothing falls home from here; a terminal id the spine no
// longer carries is the router's case.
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

// The phone header's identity block. It renders `mobileHeaderLanes`, which
// derives both lanes from the desktop chip model, and the shared
// `HeaderChipGlyph`, so a chip kind is drawn as the same glyph on both surfaces.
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
    // A standalone agent's answer to the project question: without the label,
    // nothing in the header says where the agent is working.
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
  /// Whether the flap's show/hide takes presses (see `FlapToggle`).
  flapToggleStill: boolean
}

// The agent screen's header: Back, the identity, the pull request and the
// flap's show/hide.
//
// It carries no actions, which is what buys the identity the remaining width:
// the agent's name, assistant, branch and project are what tell you which of
// half a dozen near-identical terminals you are looking at. The actions live in
// the flap hanging off the band below; the show/hide is fixed-size, so the name
// still ellipsizes before it gives way.
//
// The pull requests stay as the compact chip, the phone's whole PR surface: one
// tap to the review, or with several to the list of them. It carries `#N`
// beside the glyph, as the sidebar row and the desktop banner do, so the chip
// can be matched against the tab open in the review.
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

// The header's pull-request chip. With one pull request it is a link to it;
// with several, or while finished ones are hidden, it opens the list as a
// bottom sheet (the shared dropdown primitive at phone width), "#418 +2".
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
  // The number is data, so it stays where this surface otherwise prefers
  // icon-only, and the chip is content-sized rather than square. `shrink-0`
  // makes the identity give up width first: a truncated agent name still
  // reads, half a PR number does not.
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

// Which pane screen is on, and nothing else: a router with no state of its own.
// The flight machine belongs to the screen, and a router holding one too would
// step timers and re-render this tree for a flight it is not showing.
function TerminalScreen() {
  const { spine, selectedSessionId, selectedTarget } = useDux()
  const ownerScreen = terminalOwnerScreen(selectedTarget)
  if (ownerScreen) return ownerScreen

  const session = spine?.sessions.find((item) => item.id === selectedSessionId)
  if (!selectedTarget || !session) return <HomeScreen />
  return <AgentTerminalScreen session={session} target={selectedTarget} />
}

// The agent spoke: the agent's chrome stack over its stack, with the flap and
// the pill rendered from the ONE flight phase this screen owns. A phone shows
// the agent or its terminals, never both: the part the selection names, with
// that part's strip, and the switch in the flap moves between them.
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
  // Theater's one exception, phone only (desktop has Escape): a full-pane cover
  // withholds the pill, so the header is the only way back and comes back with
  // it. Nothing writes the mode; the chrome leaves again once the cover goes.
  // The row's card counts too, over a tab with no pane of its own.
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
  // Both strips show or neither, and only the shown part's is on screen. Under
  // the take-over card nothing says the agent has terminals to a device that
  // does not drive it: whichever part is shown, the strip is the agent's, drawn
  // only where an agent with no terminals would draw it.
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
      {/* The phone shell's chrome stack: the header and the shown part's strip,
        * which leave together on the one flag. The actions beside them are in
        * the flap below, which detaches into the floating pill rather than
        * leaving. Theater is the only thing that hides them. */}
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
        {/* The flap is a sibling of the stack, not part of its overlay, which is
          * withheld while a full-pane cover owns the terminal; under such a
          * cover it rides the returned chrome, docked rather than half flown. */}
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

// The changes spoke: a slim back bar over the full-screen shared changed-files
// pane. A tapped file opens in the standalone editor page in this same browser
// tab, and Back comes back here.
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

// The screen the URL names, plus the one it cannot name: a route pointing at an
// agent or a terminal that no longer exists. Not-found is checked first only to stay ahead of
// the hub, which is the fallthrough at the bottom; it cannot compete with the
// other branches, since `setRouteNotFound` commits the home screen in the same
// patch and any patch carrying a target clears the flag.
export function MobileShell() {
  const { mobileScreen, routeNotFound } = useDux()

  if (routeNotFound) return <RouteNotFoundScreen missing={routeNotFound} />
  if (mobileScreen === "terminal") return <TerminalScreen />
  if (mobileScreen === "changes") return <ChangesScreen />
  return <HomeScreen />
}
