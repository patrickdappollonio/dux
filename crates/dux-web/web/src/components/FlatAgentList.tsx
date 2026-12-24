import {
  DndContext,
  MouseSensor,
  TouchSensor,
  closestCenter,
  useSensor,
  useSensors,
} from "@dnd-kit/core"
import type { DragEndEvent } from "@dnd-kit/core"
import {
  SortableContext,
  useSortable,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable"
import {
  ArrowDownWideNarrow,
  Bot,
  Check,
  ChevronRight,
  Folder,
  GitPullRequest,
  OctagonX,
  Plus,
  SquarePlus,
  SquareTerminal,
  TriangleAlert,
} from "lucide-react"
import type { ComponentProps, CSSProperties, ReactNode } from "react"
import { useLayoutEffect, useRef, useState } from "react"

import { Badge } from "@/components/ui/badge"
import { ErrorLine } from "@/components/ErrorLine"
import { EllipsisMenuTrigger } from "@/components/EllipsisMenuTrigger"
import { AgentVitalsTooltip } from "@/components/AgentVitalsTooltip"
import { MatchHighlight } from "@/components/MatchHighlight"
import { RowStateWord } from "@/components/RowStateWord"
import { WorkingGlyph } from "@/components/WorkingGlyph"
import { providerMarkForSession } from "@/lib/providerMark"
import { useWorkingPulseAnchor } from "@/hooks/use-working-cue"
import {
  agentRowKey,
  selectedRowKey,
  terminalRowKey,
  useRevealSelectedRow,
} from "@/hooks/use-reveal-selected-row"
import { useSearchPick } from "@/hooks/use-search-pick"
import { ACTIVE_ROW_RING } from "@/lib/focusRing"
import { PaneMenuBody } from "@/components/PaneMenu"
import {
  quietTailManualChoice,
  setQuietTailManualChoice,
} from "@/lib/quietTailChoice"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { SearchField } from "@/components/ui/search-field"
import { ActionButton } from "@/components/ui/action-button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { EmptyState } from "@/components/ui/empty"
import { InlineCode } from "@/components/ui/inline-code"
import { ScrollList, ScrollListRows } from "@/components/ui/scroll-list"
import { agentRowVisual, ATTENTION_LOOK, FAILED_LOOK } from "@/lib/agentRow"
import {
  AGENT_MATCH_RANK,
  type AgentMatch,
  agentSearchLocation,
  matchCharRange,
  type MatchLine,
  matchesTerminalQuery,
  normalizeQuery,
  REORDER_REFUSED_DURING_SEARCH,
  sessionMatchLine,
  sessionSearchMatch,
} from "@/lib/agentSearch"
import { changesCountFor } from "@/lib/agentVitals"
import { proseText, renderProse } from "@/lib/prose"
import {
  MOUSE_DRAG_ACTIVATION,
  TOUCH_DRAG_ACTIVATION,
} from "@/lib/dragActivation"
import { rowDragTransform, SORT_MODIFIERS } from "@/lib/dragBounds"
import {
  FLAT_SORT_LABELS,
  flatRowKey,
  isListTerminal,
  isQuietSession,
  listDragBaseline,
  orderFlatRows,
  overlaidListInputs,
  planListDrop,
  quietTailForcedOpen,
  stateWord,
  type FlatRow,
  type FlatSortKey,
} from "@/lib/flatList"
import {
  assembleFlatTerminals,
  CLOSING_WORD,
  foldTerminalRows,
  terminalStateWord,
  type FlatTerminal,
} from "@/lib/flatTerminals"
import {
  closingListRows,
  closingTerminalsOf,
  rowClosingTerminals,
  withClosingRows,
} from "@/lib/closing"
import { ClosingGlyph } from "@/components/ClosingGlyph"
import { MenuReasonsHead } from "@/components/MenuReason"
import { useMenuReason } from "@/hooks/use-menu-reason"
import { usePartChangeReason } from "@/hooks/use-agent-active-elsewhere"
import {
  prAriaLabel,
  prIconClass,
  prIconHoverClass,
  prStateLabel,
  prBadgeTooltip,
  sessionPrs,
} from "@/lib/pr"
import {
  REVEAL_ROW,
} from "@/lib/hoverReveal"
import { launcherVerb } from "@/lib/launcherVerb"
import { notifyInfo } from "@/lib/notify"
import { partitionProjects } from "@/lib/projects"
import {
  sessionLabel,
  workingCopyMissing,
  workspaceLocation,
  workspaceProjectId, folderDisplayName } from "@/lib/agentWorkspace"
import {
  agentSortValue,
  isWorkspaceUnreachable,
  openAddProject,
  openForceStopClosing,
  openNewAgentPicker,
  placeTerminalsInList,
  reorderAgents,
  reorderTerminals,
  setAgentSearch,
  setAgentSort,
  terminalRowLanding,
  useDux,
} from "@/lib/store"
import { terminalForeground, terminalRowTabs, terminalTitle } from "@/lib/terminals"
import type { DuxState, SelectedTarget, TerminalOwnerRef } from "@/lib/store"
import { matchOwner } from "@/lib/terminalOwner"
import type { SessionView } from "@/lib/types"
import { cn } from "@/lib/utils"

// How a flat row's tap resolves. Desktop just selects; mobile also drives the
// hub-to-terminal navigation. Passed in so the one shared list serves both.
export interface FlatSelectHandlers {
  onSelectSession: (sessionId: string) => void
  onSelectTerminal: (terminalId: string, owner: TerminalOwnerRef) => void
}

// Display-only label so the row stays one click target; project actions live in the ⋯ menu.
function ProjectTag({ name, query }: { name: string; query: string }) {
  return (
    <span className="flex min-w-0 shrink items-baseline gap-1 text-muted-foreground">
      <Folder className="size-3 shrink-0 self-center" />
      <span className="min-w-0 truncate">
        <HighlightedText text={name} query={query} />
      </span>
    </span>
  )
}

// Replaces `ProjectTag` on line two so a missing worktree is not masked by a healthy project name.
function WorkingCopyMissingTag() {
  return (
    <span className="flex min-w-0 shrink items-baseline gap-1 text-destructive">
      <TriangleAlert className="size-3 shrink-0 self-center" />
      <span className="min-w-0 truncate">working copy missing</span>
    </span>
  )
}

function StandaloneTag({ label, query }: { label: string; query: string }) {
  return (
    <span className="flex min-w-0 shrink items-baseline gap-1 text-dux-standalone">
      <span aria-hidden>✷</span>
      <span className="sr-only">standalone</span>
      <span className="min-w-0 truncate">
        <HighlightedText text={folderDisplayName(label)} query={query} />
      </span>
    </span>
  )
}

// Centered against line two's baseline-aligned flex row because an empty box has no baseline.
function Dot({ className }: { className: string }) {
  return <span className={cn("size-1 shrink-0 self-center rounded-full bg-current opacity-50", className)} />
}

// Baseline-aligned so monospace labels and sans-serif state words share one baseline.
function RowLineTwo({ children }: { children: ReactNode }) {
  return (
    <span className="flex items-baseline gap-1.5 text-xs text-muted-foreground">
      {children}
    </span>
  )
}

function RowTabCount({ count }: { count: number }) {
  if (count <= 1) return null
  return (
    <>
      <Dot className="text-muted-foreground" />
      <span className="shrink-0">{count} tabs</span>
    </>
  )
}

function TypingCaret() {
  return (
    <span
      aria-hidden
      className="inline-block h-3.5 w-0.5 shrink-0 rounded-full bg-dux-typing align-middle motion-safe:animate-typing-caret motion-reduce:opacity-100"
    />
  )
}

function HighlightedText({ text, query }: { text: string; query: string }) {
  const range = matchCharRange(text, query)
  return <MatchHighlight text={text} ranges={range ? [range] : []} />
}

function RowName({
  text,
  query,
  className,
  ...rest
}: {
  text: string
  query: string
} & ComponentProps<"span">) {
  return (
    <span {...rest} className={cn("min-w-0 flex-1 truncate text-sm", className)}>
      <HighlightedText text={text} query={query} />
    </span>
  )
}

const SEARCH_LINE_ELLIPSIS = "…"
const graphemeSegmenter =
  typeof Intl !== "undefined" && typeof Intl.Segmenter === "function"
    ? new Intl.Segmenter(undefined, { granularity: "grapheme" })
    : null

function splitGraphemes(text: string): string[] {
  if (graphemeSegmenter) {
    return Array.from(graphemeSegmenter.segment(text), (segment) => segment.segment)
  }
  return Array.from(text)
}

interface CutSearchLine {
  text: string
  highlight: { start: number; end: number } | null
}

// Truncates `text` to `maxWidth` around the highlighted range with `…` markers.
// Mirrors `cut_search_match_line` in `crates/dux-tui/src/app/render.rs`.
function cutSearchMatchLine(
  text: string,
  highlight: { start: number; end: number },
  maxWidth: number,
  measure: (sample: string) => number,
): CutSearchLine {
  const clusters = splitGraphemes(text)
  const charStart: number[] = new Array(clusters.length + 1)
  let charCount = 0
  for (let i = 0; i < clusters.length; i++) {
    charStart[i] = charCount
    charCount += Array.from(clusters[i]).length
  }
  charStart[clusters.length] = charCount

  const hs = Math.min(Math.max(highlight.start, 0), charCount)
  const he = Math.min(Math.max(highlight.end, hs), charCount)
  const fullHighlight = hs < he ? { start: hs, end: he } : null

  if (maxWidth <= 0) return { text: "", highlight: null }
  if (measure(text) <= maxWidth) return { text, highlight: fullHighlight }
  if (measure(SEARCH_LINE_ELLIPSIS) > maxWidth) return { text: "", highlight: null }

  const n = clusters.length
  let hStart = n
  for (let i = 0; i < n; i++) {
    if (charStart[i + 1] > hs) {
      hStart = i
      break
    }
  }
  let hEnd = n
  for (let i = 0; i <= n; i++) {
    if (charStart[i] >= he) {
      hEnd = i
      break
    }
  }

  const candidate = (start: number, end: number) =>
    (start > 0 ? SEARCH_LINE_ELLIPSIS : "") +
    clusters.slice(start, end).join("") +
    (end < n ? SEARCH_LINE_ELLIPSIS : "")
  const fits = (start: number, end: number) => measure(candidate(start, end)) <= maxWidth

  let best: { start: number; end: number; matchVisible: number; hiddenSides: number } | null = null
  let end = hStart

  for (let start = 0; start <= hStart; start++) {
    if (end < start) end = start
    while (end > start && !fits(start, end)) end--
    while (end < n && fits(start, end + 1)) end++
    if (end <= start) continue
    if (hStart < hEnd && end <= hStart) continue

    const matchVisible = hStart < hEnd ? Math.min(end, hEnd) - hStart : 0
    const hiddenSides = (start > 0 ? 1 : 0) + (end < n ? 1 : 0)
    // Fewer hidden sides keeps the start whole for early matches and the tail whole for late ones.
    const better =
      best === null ||
      matchVisible > best.matchVisible ||
      (matchVisible === best.matchVisible && hiddenSides < best.hiddenSides)
    if (better) {
      best = { start, end, matchVisible, hiddenSides }
    }
  }

  if (best === null) {
    return { text: SEARCH_LINE_ELLIPSIS, highlight: null }
  }

  const out = candidate(best.start, best.end)
  const offset = best.start > 0 ? 1 : 0
  const visibleFrom = charStart[best.start]
  const visibleTo = charStart[best.end]
  const litFrom = Math.min(Math.max(hs, visibleFrom), visibleTo)
  const litTo = Math.min(Math.max(he, litFrom), visibleTo)
  return {
    text: out,
    highlight:
      litFrom < litTo
        ? { start: offset + litFrom - visibleFrom, end: offset + litTo - visibleFrom }
        : null,
  }
}

let searchLineCanvas: HTMLCanvasElement | null = null

function measureTextForElement(el: HTMLElement): ((sample: string) => number) | null {
  if (typeof document === "undefined") return null
  if (!searchLineCanvas) searchLineCanvas = document.createElement("canvas")
  let ctx: CanvasRenderingContext2D | null
  try {
    ctx = searchLineCanvas.getContext("2d")
  } catch {
    return null
  }
  if (!ctx) return null
  const style = getComputedStyle(el)
  const font =
    style.font || `${style.fontStyle} ${style.fontWeight} ${style.fontSize} ${style.fontFamily}`
  if (font.trim()) ctx.font = font
  if ("letterSpacing" in ctx) {
    ctx.letterSpacing =
      style.letterSpacing && style.letterSpacing !== "normal" ? style.letterSpacing : "0px"
  }
  const measureCtx = ctx
  return (sample: string) => measureCtx.measureText(sample).width
}

function sameCut(a: CutSearchLine | null, b: CutSearchLine | null): boolean {
  if (a === b) return true
  if (!a || !b) return false
  return (
    a.text === b.text &&
    a.highlight?.start === b.highlight?.start &&
    a.highlight?.end === b.highlight?.end
  )
}

// Third row line for matches in fields not shown on lines one and two (e.g. PRs);
// measured in JS so narrow rows window around the match instead of tail-truncating it.
function RowSearchLine({ line }: { line: MatchLine }) {
  const fullText = proseText(line.prose)
  const fullStart = line.highlight.start
  const fullEnd = line.highlight.end
  const fullKey = `${fullStart}:${fullEnd}:${fullText}`
  const ref = useRef<HTMLSpanElement | null>(null)
  const tightenRef = useRef({ key: "", slack: 0, tries: 0 })
  const [measured, setMeasured] = useState<{ key: string; cut: CutSearchLine } | null>(null)

  useLayoutEffect(() => {
    const el = ref.current
    if (!el) return
    let cancelled = false

    const recompute = () => {
      if (cancelled) return
      const available = el.getBoundingClientRect().width
      const measure = available > 0 ? measureTextForElement(el) : null
      if (!measure) {
        setMeasured(null)
        return
      }
      tightenRef.current = { key: fullKey, slack: 0, tries: 0 }
      const cut = cutSearchMatchLine(fullText, { start: fullStart, end: fullEnd }, available, measure)
      setMeasured((prev) =>
        prev && prev.key === fullKey && sameCut(prev.cut, cut) ? prev : { key: fullKey, cut },
      )
    }

    recompute()

    const observer =
      typeof ResizeObserver === "undefined" ? null : new ResizeObserver(recompute)
    observer?.observe(el)

    // Bundled web fonts can finish loading after first layout and widen or narrow
    // glyphs, so re-measure once font metrics settle.
    if (typeof document !== "undefined" && document.fonts?.ready) {
      void document.fonts.ready.then(recompute)
    }

    return () => {
      cancelled = true
      observer?.disconnect()
    }
  }, [fullKey, fullText, fullStart, fullEnd])

  // Canvas `measureText` can under-measure DOM text with `<mark>` boundaries by
  // ~1px; shrink the budget up to 3 times if the rendered span still overflows.
  useLayoutEffect(() => {
    const el = ref.current
    if (!el || !measured || measured.key !== fullKey) return
    if (measured.cut.text === "" || measured.cut.text === SEARCH_LINE_ELLIPSIS) return
    const overflow = el.scrollWidth - el.clientWidth
    if (overflow <= 0 || el.clientWidth <= 0) return
    const t = tightenRef.current
    if (t.key !== fullKey) {
      t.key = fullKey
      t.slack = 0
      t.tries = 0
    }
    if (t.tries >= 3) return
    const available = el.getBoundingClientRect().width
    const measure = available > 0 ? measureTextForElement(el) : null
    if (!measure) return
    t.tries += 1
    t.slack += overflow + 1
    const cut = cutSearchMatchLine(
      fullText,
      { start: fullStart, end: fullEnd },
      Math.max(0, available - t.slack),
      measure,
    )
    setMeasured((prev) =>
      prev && prev.key === fullKey && sameCut(prev.cut, cut) ? prev : { key: fullKey, cut },
    )
  }, [fullKey, fullText, fullStart, fullEnd, measured])

  const shown: CutSearchLine =
    measured && measured.key === fullKey
      ? measured.cut
      : {
          text: fullText,
          highlight: fullStart < fullEnd ? { start: fullStart, end: fullEnd } : null,
        }

  return (
    <span
      ref={ref}
      data-slot="row-search-line"
      className="min-w-0 truncate text-xs text-muted-foreground opacity-70"
    >
      <MatchHighlight
        text={shown.text}
        ranges={shown.highlight ? [shown.highlight] : []}
      />
    </span>
  )
}

// The rounded strip both a row of agents and a row of terminals sits on.
function FlatRowShell({
  selected,
  picked,
  children,
}: {
  selected: boolean
  picked: boolean
  children: ReactNode
}) {
  return (
    <div
      data-slot="flat-row-shell"
      className={cn(
        "relative flex items-stretch rounded-md pr-1 transition-colors",
        REVEAL_ROW,
        "hover:bg-sidebar-accent hover:text-sidebar-accent-foreground",
        selected && "bg-sidebar-accent text-sidebar-accent-foreground",
        picked && ACTIVE_ROW_RING,
      )}
    >
      {children}
    </div>
  )
}

function AgentFlatRow({
  session,
  projectName,
  selectedTarget,
  handlers,
  sortable,
  query,
  pickId,
  picked = false,
}: {
  session: SessionView
  projectName: string
  selectedTarget: SelectedTarget | null
  handlers: FlatSelectHandlers
  sortable: boolean
  query: string
  pickId?: string
  picked?: boolean
}) {
  const label = sessionLabel(session)
  const agentSelected =
    selectedTarget?.kind === "agent" && selectedTarget.sessionId === session.id
  const { working, dimmed, attention, typing, failed } = agentRowVisual(
    session.status,
    session.working,
    session.needs_attention,
    session.typing,
    session.turn_failed_unseen,
  )
  const word = stateWord(session)
  // The glyph's frame and the state word, so the word's pulse stays in step
  // with the glyph's bounce when work resumes mid-settle.
  const frameRef = useRef<HTMLSpanElement>(null)
  const wordRef = useRef<HTMLSpanElement>(null)
  useWorkingPulseAnchor(working, frameRef, wordRef)
  const location = workspaceLocation(session.workspace)
  const copyMissing = workingCopyMissing(session.workspace)
  const tabCount = session.tabs.length
  const searchLine = sessionMatchLine(
    session,
    agentSearchLocation(session, () => projectName),
    query,
  )

  const { changes, bootstrap, pendingSlotTab } = useDux()
  const changesCount = changesCountFor(changes, session.id)

  const { attributes, listeners, setNodeRef, transform, transition, isDragging } =
    useSortable({ id: agentRowKey(session.id) })
  const style: CSSProperties = {
    // Lock the drag to Y: the scroll container is overflow-x visible, so a
    // sideways drag flies the row out over the center pane.
    transform: rowDragTransform(transform),
    transition,
    opacity: isDragging ? 0.6 : undefined,
  }
  const dragProps = sortable ? { ...attributes, ...listeners } : {}

  return (
    // Lift while dragging so a touch-hold drag reads as grabbed before moving.
    <div
      ref={setNodeRef}
      style={style}
      data-sidebar-row={agentRowKey(session.id)}
      className={cn("flex flex-col", isDragging && "z-10 rounded-md shadow-lg")}
    >
      <FlatRowShell selected={agentSelected} picked={picked}>
        <SimpleTooltip
          content={
            <AgentVitalsTooltip
              session={session}
              projectName={projectName}
              changesCount={changesCount}
            />
          }
          side="right"
          delay={600}
        >
          <button
            {...dragProps}
            type="button"
            id={pickId}
            onClick={() => handlers.onSelectSession(session.id)}
            className={cn(
              "flex min-w-0 flex-1 touch-manipulation items-start gap-2.5 py-2 pl-2 text-left max-md:min-h-11",
              dimmed && "opacity-70",
            )}
          >
            <span
              aria-label={attention ? "Needs attention" : failed ? "Failed" : undefined}
              className="mt-0.5 inline-flex shrink-0"
            >
              <WorkingGlyph
                mark={providerMarkForSession(
                  bootstrap?.provider_drop_paste,
                  session,
                  pendingSlotTab,
                )}
                working={working}
                look={
                  attention
                    ? ATTENTION_LOOK
                    : failed
                      ? FAILED_LOOK
                      : "text-sidebar-accent-foreground"
                }
                frameRef={frameRef}
                className="size-4.5"
              />
            </span>
            <span className="flex min-w-0 flex-1 flex-col gap-0.5">
              <span className="flex items-center gap-2">
                <RowName text={label} query={query} />
                {session.pr ? <AgentRowPrBadge session={session} /> : null}
                {/* Rightmost so the caret stays put whether or not a PR badge is shown. */}
                {typing ? <TypingCaret /> : null}
              </span>
              <RowLineTwo>
                {copyMissing ? (
                  <WorkingCopyMissingTag />
                ) : location.kind === "folder" ? (
                  <StandaloneTag label={location.label} query={query} />
                ) : (
                  <ProjectTag name={projectName} query={query} />
                )}
                <Dot className="text-muted-foreground" />
                {/* Keyed on label to remount and replay the fade transition on state change. */}
                <RowStateWord
                  key={word.label}
                  ref={wordRef}
                  word={word}
                  working={working}
                />
                {/* Branch is intentionally omitted here (shown in `InsetHeader`, still searchable). */}
                <RowTabCount count={tabCount} />
              </RowLineTwo>
              {searchLine ? <RowSearchLine line={searchLine} /> : null}
            </span>
          </button>
        </SimpleTooltip>

        <DropdownMenu>
          <EllipsisMenuTrigger
            placement="row"
            reveal="hover-or-focus"
            fit="compact"
            aria-label="Session actions"
          />
          <DropdownMenuContent side="right" align="start">
            <PaneMenuBody
              subject={{ kind: "agent", session }}
              // Settings lives in the surrounding shell's cog outside this menu.
              settingsDrill={false}
            />
          </DropdownMenuContent>
        </DropdownMenu>
      </FlatRowShell>
    </div>
  )
}

function TerminalFlatRow({
  entry: { terminal, siblings, owner, ownerLabel, drawnTabs },
  active,
  onSelect,
  sortable,
  query,
  pickId,
  picked = false,
}: {
  entry: FlatTerminal
  active: boolean
  onSelect: (terminalId: string, owner: TerminalOwnerRef) => void
  sortable: boolean
  query: string
  pickId?: string
  picked?: boolean
}) {
  // Idle rows show plain "Terminal" here rather than the numbered title used on other surfaces.
  const title =
    terminalForeground(terminal) === null
      ? "Terminal"
      : terminalTitle(terminal, siblings)
  const working = terminal.working && !terminal.typing
  const word = terminalStateWord(terminal)
  const tabCount = drawnTabs
  const frameRef = useRef<HTMLSpanElement>(null)
  const wordRef = useRef<HTMLSpanElement>(null)
  useWorkingPulseAnchor(working, frameRef, wordRef)

  const isStandalone = matchOwner(owner, {
    session: () => false,
    project: () => false,
    standalone: () => true,
  })

  const { attributes, listeners, setNodeRef, transform, transition, isDragging } =
    useSortable({ id: terminalRowKey(terminal) })
  const style: CSSProperties = {
    transform: rowDragTransform(transform),
    transition,
    opacity: isDragging ? 0.6 : undefined,
  }
  const dragProps = sortable ? { ...attributes, ...listeners } : {}

  return (
    <div
      ref={setNodeRef}
      style={style}
      data-sidebar-row={terminalRowKey(terminal)}
      // The lift belongs on the element carrying the drag transform: a transform
      // makes its own stacking context, so a z-index inside it cannot rise.
      className={cn(isDragging && "z-10 rounded-md shadow-lg")}
    >
      <FlatRowShell selected={active} picked={picked}>
        <button
          {...dragProps}
          type="button"
          id={pickId}
          onClick={() => onSelect(terminalRowLanding(terminal.id), owner)}
          className="flex min-w-0 flex-1 touch-manipulation items-start gap-2.5 py-2 pl-2 text-left max-md:min-h-10"
        >
          <WorkingGlyph
            icon={SquareTerminal}
            working={working}
            frameRef={frameRef}
            frameClassName="mt-0.5"
            className="size-4 text-muted-foreground"
          />
          <span className="flex min-w-0 flex-1 flex-col gap-0.5">
            <span className="flex items-center gap-2">
              <SimpleTooltip
                content={title !== terminal.label ? terminal.label : null}
                side="right"
              >
                <RowName text={title} query={query} />
              </SimpleTooltip>
              {terminal.typing ? <TypingCaret /> : null}
            </span>
            <RowLineTwo>
              {isStandalone ? (
                <StandaloneTag label={ownerLabel} query={query} />
              ) : (
                <span className="flex min-w-0 shrink items-baseline gap-1">
                  <span aria-hidden>↳</span>
                  <span className="min-w-0 truncate">
                    <HighlightedText text={ownerLabel} query={query} />
                  </span>
                </span>
              )}
              <Dot className="text-muted-foreground" />
              <RowStateWord key={word.label} ref={wordRef} word={word} working={working} />
              <RowTabCount count={tabCount} />
            </RowLineTwo>
          </span>
        </button>
        <DropdownMenu>
          <EllipsisMenuTrigger
            placement="row"
            reveal="hover-or-focus"
            fit="compact"
            aria-label="Terminal actions"
          />
          <DropdownMenuContent side="right" align="start">
            <PaneMenuBody
              subject={{ kind: "terminal", terminalId: terminal.id, owner }}
              // Settings lives in the surrounding shell's cog outside this menu.
              settingsDrill={false}
            />
          </DropdownMenuContent>
        </DropdownMenu>
      </FlatRowShell>
    </div>
  )
}

// A terminal row whose every tab a person closed and whose shells have not
// exited yet: drawn in its place with the word Closing, never dragged or typed
// into; picking it shows its closing card, and its menu's one action
// force-stops them.
function ClosingTerminalFlatRow({
  entry: { terminal, owner, ownerLabel, drawnTabs },
  active,
  onSelect,
  query,
}: {
  entry: FlatTerminal
  active: boolean
  onSelect: (terminalId: string, owner: TerminalOwnerRef) => void
  query: string
}) {
  const isStandalone = matchOwner(owner, {
    session: () => false,
    project: () => false,
    standalone: () => true,
  })
  const changeReason = usePartChangeReason()({ terminalId: terminal.id })
  const reason = useMenuReason(changeReason)
  const rowId = terminal.row?.id
  return (
    <div data-sidebar-row={terminalRowKey(terminal)} data-closing-row={terminal.id}>
      <FlatRowShell selected={active} picked={false}>
        <button
          type="button"
          onClick={() => onSelect(terminal.id, owner)}
          className="flex min-w-0 flex-1 touch-manipulation items-start gap-2.5 py-2 pl-2 text-left max-md:min-h-10"
        >
          <ClosingGlyph size="row" />
          <span className="flex min-w-0 flex-1 flex-col gap-0.5">
            <span className="flex items-center gap-2">
              <RowName text={terminal.label} query={query} />
            </span>
            <RowLineTwo>
              {isStandalone ? (
                <StandaloneTag label={ownerLabel} query={query} />
              ) : (
                <span className="flex min-w-0 shrink items-baseline gap-1">
                  <span aria-hidden>↳</span>
                  <span className="min-w-0 truncate">
                    <HighlightedText text={ownerLabel} query={query} />
                  </span>
                </span>
              )}
              <Dot className="text-muted-foreground" />
              <RowStateWord word={CLOSING_WORD} working={false} />
              <RowTabCount count={drawnTabs} />
            </RowLineTwo>
          </span>
        </button>
        <DropdownMenu>
          <EllipsisMenuTrigger
            placement="row"
            reveal="hover-or-focus"
            fit="compact"
            aria-label="Terminal actions"
          />
          <DropdownMenuContent side="right" align="start">
            <MenuReasonsHead reasons={[reason]} />
            <DropdownMenuItem
              disabled={changeReason !== null}
              aria-describedby={reason.describedBy}
              onClick={() =>
                openForceStopClosing(
                  rowId === undefined
                    ? { kind: "terminal", terminalId: terminal.id }
                    : { kind: "row", rowId },
                )
              }
            >
              <OctagonX />
              Force stop…
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </FlatRowShell>
    </div>
  )
}

// Collapsible section for inactive (detached/exited) agents.
function QuietTail({
  sessions,
  projectName,
  selectedTarget,
  handlers,
  query,
  open,
  onToggle,
  pickedKey,
  pickId,
}: {
  sessions: SessionView[]
  projectName: (id: string) => string
  selectedTarget: SelectedTarget | null
  handlers: FlatSelectHandlers
  query: string
  open: boolean
  onToggle: () => void
  pickedKey: string | null
  pickId: (key: string) => string
}) {
  if (sessions.length === 0) return null
  return (
    <div className="mt-2 border-t border-border/50 pt-2">
      <button
        type="button"
        onClick={onToggle}
        aria-expanded={open}
        className="flex w-full items-center gap-1.5 rounded-md px-2 py-1.5 text-xs font-medium text-muted-foreground transition-colors hover:bg-sidebar-accent hover:text-foreground max-md:min-h-10 pointer-coarse:min-h-10"
      >
        <ChevronRight
          className={cn(
            "size-3 shrink-0 transition-transform",
            open && "rotate-90",
          )}
        />
        <span>Inactive</span>
        <Badge variant="muted" size="sm">
          {sessions.length}
        </Badge>
      </button>
      {open ? (
        <div className="mt-1">
          <ScrollListRows gap="normal" semantics="none">
            {sessions.map((session) => (
              <AgentFlatRow
                key={session.id}
                session={session}
                projectName={projectName(
                  workspaceProjectId(session.workspace) ?? "",
                )}
                selectedTarget={selectedTarget}
                handlers={handlers}
                sortable={false}
                query={query}
                pickId={pickId(agentRowKey(session.id))}
                picked={pickedKey === agentRowKey(session.id)}
              />
            ))}
          </ScrollListRows>
        </div>
      ) : null}
    </div>
  )
}

function useQuietTailOpen({
  query,
  searchHit,
  anyActive,
}: {
  query: string
  searchHit: boolean
  // Pre-search across all agents, not only the filtered rows.
  anyActive: boolean
}) {
  // `null` keeps the section auto-managed (open when the whole workspace is dormant).
  const [manual, setManual] = useState<boolean | null>(quietTailManualChoice())
  const setManualChoice = (next: boolean) => {
    setQuietTailManualChoice(next)
    setManual(next)
  }
  const open = manual ?? !anyActive
  // Tracks the normalized query when collapsed so case/whitespace edits do not re-expand it.
  const normalizedQuery = normalizeQuery(query)
  const [dismissedQuery, setDismissedQuery] = useState<string | null>(null)
  const [prevQuery, setPrevQuery] = useState(normalizedQuery)
  if (normalizedQuery !== prevQuery) {
    setPrevQuery(normalizedQuery)
    if (dismissedQuery !== null && dismissedQuery !== normalizedQuery) {
      setDismissedQuery(null)
    }
  }
  const forcedOpen = quietTailForcedOpen(normalizedQuery, dismissedQuery, searchHit)
  const effectiveOpen = forcedOpen || open
  const toggle = () => {
    if (effectiveOpen) {
      if (forcedOpen) setDismissedQuery(normalizedQuery)
      setManualChoice(false)
    } else {
      setDismissedQuery(null)
      setManualChoice(true)
    }
  }
  return { open: effectiveOpen, toggle }
}

const SORT_KEYS: FlatSortKey[] = ["active", "updated", "created", "name", "manual"]

function SortControl() {
  const agentSort = agentSortValue(useDux())
  // `name_desc` is omitted from the default choices and shown only while already active.
  const keys: FlatSortKey[] =
    agentSort === "name_desc" ? [...SORT_KEYS, "name_desc"] : SORT_KEYS
  return (
    <DropdownMenu>
      <SimpleTooltip content={`Sorted by ${FLAT_SORT_LABELS[agentSort]}`}>
        {/* Static "Sort" label avoids wrapping or width jitter in a narrow
            sidebar, where it folds away so the header does not crowd. */}
        <DropdownMenuTrigger
          render={
            <ActionButton
              purpose="standard"
              size="sm"
              icon={ArrowDownWideNarrow}
              foldWords="narrowListHeader"
              opensMenu
              aria-label="Sort agents"
            >
              Sort
            </ActionButton>
          }
        />
      </SimpleTooltip>
      <DropdownMenuContent align="end">
        {keys.map((key) => (
          <DropdownMenuItem key={key} onClick={() => setAgentSort(key)}>
            {agentSort === key ? <Check /> : <span className="size-4" />}
            {FLAT_SORT_LABELS[key]}
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

function sessionMatch(
  session: SessionView,
  projectName: (id: string) => string,
  query: string,
): AgentMatch | null {
  return sessionSearchMatch(session, agentSearchLocation(session, projectName), query)
}

// Filters and stably groups weaker matches (e.g. PR-repo hits) after direct ones;
// `moved` reports whether ranking changed any row's normal order.
function byMatchRank<T>(
  rows: T[],
  match: (row: T) => AgentMatch | null,
): { rows: T[]; moved: boolean } {
  const hits = rows
    .map((row) => ({ row, rank: match(row) }))
    .filter((hit) => hit.rank !== null)
    .map((hit) => ({ row: hit.row, rank: AGENT_MATCH_RANK[hit.rank!] }))
  const moved = hits.some((hit, i) => i > 0 && hits[i - 1].rank > hit.rank)
  return {
    rows: hits.sort((a, b) => a.rank - b.rank).map((hit) => hit.row),
    moved,
  }
}

interface FlatListEmptyState {
  nothing: boolean
  nothingMatches: boolean
  emptyVerbIsAddProject: boolean
}

function flatListEmptyState(input: {
  // Null while the spine is unloaded, which is not yet a zero project count.
  projectCount: number | null
  agentCount: number
  terminalCount: number
  visibleRows: number
  query: string
}): FlatListEmptyState {
  return {
    nothing: input.agentCount === 0 && input.terminalCount === 0,
    nothingMatches: input.query.trim() !== "" && input.visibleRows === 0,
    emptyVerbIsAddProject: launcherVerb(input.projectCount) === "add-project",
  }
}

function flatAgentListModel(dux: DuxState) {
  const { spine, selectedTarget, agentSearch: rawAgentSearch } = dux
  const workspaceError = dux.workspaceError ?? null
  const workspaceUnreachable = isWorkspaceUnreachable(dux)
  const agentSort = agentSortValue(dux)
  const query = rawAgentSearch ?? ""
  const rawSessions = spine?.sessions ?? []
  const rawProjects = spine?.projects ?? []
  const { projectName } = partitionProjects(spine?.sidebar, rawProjects, rawSessions)
  const { sessions, terminals } = overlaidListInputs({
    sessions: rawSessions,
    terminals: spine?.terminals ?? [],
    pendingAgentOrder: dux.pendingAgentOrder,
    pendingTerminalOrder: dux.pendingTerminalOrder,
    pendingTerminalPlacement: dux.pendingTerminalPlacement,
  })
  // One entry per terminal row, so a row of several tabs sorts and shows once;
  // the drop plan still reads every terminal, which the server's order names.
  const liveListTerminals = foldTerminalRows(terminals)
  // A row whose every tab is closing is listed in its place until they exit,
  // and sorts as the terminal UI sorts it; nothing drags it or drops on it.
  const closing = closingTerminalsOf(spine)
  const listTerminals = withClosingRows(liveListTerminals, closingListRows(closing, terminals))
  const { main, inactive } = orderFlatRows(sessions, listTerminals, agentSort)
  const decorated = new Map(
    assembleFlatTerminals(listTerminals, sessions, rawProjects, projectName, closing).map(
      (entry) => [entry.terminal.id, entry],
    ),
  )
  const rowMatch = (row: FlatRow): AgentMatch | null => {
    if (row.kind === "agent") return sessionMatch(row.session, projectName, query)
    const entry = decorated.get(row.terminal.id)!
    const rowId = entry.terminal.row?.id
    // A closing row is found by its name and by what any of its tabs last ran.
    const tabs =
      rowId === undefined
        ? [entry.terminal]
        : entry.closing
          ? [entry.terminal, ...rowClosingTerminals(closing, rowId)]
          : terminalRowTabs(terminals, rowId)
    return tabs.some((t) => matchesTerminalQuery(t, entry.ownerLabel, entry.projectName, query))
      ? "direct"
      : null
  }
  const rankedMain = byMatchRank(main, rowMatch)
  const rankedQuiet = byMatchRank(inactive, (session) =>
    sessionMatch(session, projectName, query),
  )
  const visibleMain = rankedMain.rows
  const visibleQuiet = rankedQuiet.rows
  const agentCount = sessions.length
  const terminalCount = listTerminals.filter(isListTerminal).length
  const { nothing, nothingMatches, emptyVerbIsAddProject } = flatListEmptyState({
    projectCount: spine ? rawProjects.length : null,
    agentCount,
    terminalCount,
    visibleRows: visibleMain.length + visibleQuiet.length,
    query,
  })

  return {
    selectedTarget,
    agentSort,
    sessions,
    terminals,
    liveListTerminals,
    decorated,
    projectName,
    visibleMain,
    visibleQuiet,
    hasRows: agentCount + terminalCount > 0,
    query,
    searchMovedRows: rankedMain.moved || rankedQuiet.moved,
    manual: agentSort === "manual",
    emptyVerbIsAddProject,
    nothing,
    nothingMatches,
    workspaceError,
    workspaceUnreachable,
  }
}

type SearchPickRow =
  | { kind: "agent"; session: SessionView }
  | { kind: "terminal"; terminal: FlatTerminal }

export function FlatAgentList({ handlers }: { handlers: FlatSelectHandlers }) {
  const dux = useDux()
  const {
    selectedTarget,
    agentSort,
    sessions,
    terminals,
    liveListTerminals,
    decorated,
    projectName,
    visibleMain,
    visibleQuiet,
    hasRows,
    query,
    searchMovedRows,
    manual,
    emptyVerbIsAddProject,
    nothing,
    nothingMatches,
    workspaceError,
    workspaceUnreachable,
  } = flatAgentListModel(dux)
  const agentSearch = query
  const selectedKey = selectedRowKey(selectedTarget, [
    ...terminals,
    ...closingTerminalsOf(dux.spine),
  ])
  const revealRef = useRevealSelectedRow(selectedKey)
  const sensors = useSensors(
    useSensor(MouseSensor, { activationConstraint: MOUSE_DRAG_ACTIVATION }),
    useSensor(TouchSensor, { activationConstraint: TOUCH_DRAG_ACTIVATION }),
  )

  const quietTail = useQuietTailOpen({
    query,
    searchHit: query.trim() !== "" && visibleQuiet.length > 0,
    // Unfiltered agents only (matching the TUI): search hiding active agents
    // does not auto-open the inactive tail, and terminals do not count as active.
    anyActive: sessions.some((session) => !isQuietSession(session)),
  })
  // A search's pick passes over a closing row, which has no screen to open.
  const isClosingRow = (row: FlatRow) =>
    row.kind === "terminal" && decorated.get(row.terminal.id)!.closing
  const searchPick = useSearchPick<SearchPickRow>({
    query,
    items: [
      ...visibleMain
        .filter((row) => !isClosingRow(row))
        .map(
          (row): SearchPickRow =>
            row.kind === "agent"
              ? row
              : { kind: "terminal", terminal: decorated.get(row.terminal.id)! },
        ),
      ...(quietTail.open
        ? visibleQuiet.map((session) => ({ kind: "agent" as const, session }))
        : []),
    ],
    keyOf: (row) =>
      row.kind === "agent"
        ? agentRowKey(row.session.id)
        : terminalRowKey(row.terminal.terminal),
    onPick: (row) =>
      row.kind === "agent"
        ? handlers.onSelectSession(row.session.id)
        : handlers.onSelectTerminal(
            terminalRowLanding(row.terminal.terminal.id),
            row.terminal.owner,
          ),
  })

  // Drops plan against the full unfiltered order and switch sort to manual;
  // refused while search re-ranked rows, since visual slots diverge from baseline.
  function handleDragEnd(event: DragEndEvent) {
    const { active, over } = event
    if (!over) return
    if (searchMovedRows) {
      notifyInfo(REORDER_REFUSED_DURING_SEARCH)
      return
    }
    const plan = planListDrop(
      listDragBaseline(sessions, liveListTerminals, agentSort),
      String(active.id),
      String(over.id),
      sessions,
      terminals,
    )
    if (!plan) return
    const { agentOrder, placements, terminalOrder } = plan
    const settle = () => {
      if (!manual) setAgentSort("manual")
      if (agentOrder) reorderAgents(agentOrder)
      if (Object.keys(placements).length > 0) placeTerminalsInList(placements)
    }
    // The server may refuse the terminal order for an agent another device
    // drives, so the rest of the drop waits for it and a refusal applies nothing.
    if (terminalOrder) {
      void Promise.resolve(reorderTerminals(terminalOrder)).then((took) => {
        if (took !== false) settle()
      })
    } else {
      settle()
    }
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      {/* A phone's toasts start below this header, so its Sort and search stay reachable. */}
      <div data-toast-clear className="flex flex-col gap-2 px-2 pt-2 pb-3">
        <div className="@container/list-header flex items-center gap-2">
          <span className="min-w-0 flex-1 truncate text-sm font-semibold">
            Agents &amp; Terminals
          </span>
          {hasRows ? (
            <div className="ml-auto flex shrink-0 items-center gap-2">
              <SortControl />
            </div>
          ) : null}
        </div>
        {workspaceUnreachable ? null : (
          <SearchField
            value={agentSearch}
            onChange={setAgentSearch}
            label="Search agents and terminals"
            {...searchPick.fieldProps}
          />
        )}
      </div>

      <ScrollList
        scroll="own"
        height="fill"
        scrollbar="hidden"
        inset="pane"
        scrollerRef={revealRef}
      >
        {workspaceUnreachable && workspaceError !== null ? (
          <div className="py-2">
            <ErrorLine shape="block">
              {typeof workspaceError === "string"
                ? workspaceError
                : renderProse(workspaceError)}
            </ErrorLine>
          </div>
        ) : nothing ? (
          <EmptyState
            size="section"
            icon={<Bot />}
            title="No agents yet"
            description="Pick a project and dux gives the agent its own worktree."
            actions={
              <ActionButton
                purpose="standard"
                size="sm"
                icon={emptyVerbIsAddProject ? SquarePlus : Plus}
                onClick={
                  emptyVerbIsAddProject
                    ? openAddProject
                    : () => openNewAgentPicker("new")
                }
              >
                {emptyVerbIsAddProject ? "Add project" : "New agent"}
              </ActionButton>
            }
          />
        ) : nothingMatches ? (
          <EmptyState size="compact" title={<>Nothing matches <InlineCode>{query}</InlineCode>.</>} />
        ) : (
          <>
            <DndContext
              sensors={sensors}
              modifiers={SORT_MODIFIERS}
              collisionDetection={closestCenter}
              onDragEnd={handleDragEnd}
            >
              <SortableContext
                items={visibleMain.filter((row) => !isClosingRow(row)).map(flatRowKey)}
                strategy={verticalListSortingStrategy}
              >
                <ScrollListRows gap="normal" semantics="none">
                  {visibleMain.map((row) => {
                    const key = flatRowKey(row)
                    if (isClosingRow(row) && row.kind === "terminal") {
                      return (
                        <ClosingTerminalFlatRow
                          key={key}
                          entry={decorated.get(row.terminal.id)!}
                          active={selectedKey === key}
                          onSelect={handlers.onSelectTerminal}
                          query={query}
                        />
                      )
                    }
                    return row.kind === "agent" ? (
                      <AgentFlatRow
                        key={key}
                        session={row.session}
                        projectName={projectName(
                          workspaceProjectId(row.session.workspace) ?? "",
                        )}
                        selectedTarget={selectedTarget}
                        handlers={handlers}
                        sortable
                        query={query}
                        pickId={searchPick.rowId(key)}
                        picked={searchPick.activeKey === key}
                      />
                    ) : (
                      <TerminalFlatRow
                        key={key}
                        entry={decorated.get(row.terminal.id)!}
                        active={selectedKey === key}
                        onSelect={handlers.onSelectTerminal}
                        sortable
                        query={query}
                        pickId={searchPick.rowId(key)}
                        picked={searchPick.activeKey === key}
                      />
                    )
                  })}
                </ScrollListRows>
              </SortableContext>
            </DndContext>

            <QuietTail
              sessions={visibleQuiet}
              projectName={projectName}
              selectedTarget={selectedTarget}
              handlers={handlers}
              query={query}
              open={quietTail.open}
              onToggle={quietTail.toggle}
              pickedKey={searchPick.activeKey}
              pickId={searchPick.rowId}
            />
          </>
        )}
      </ScrollList>
    </div>
  )
}

function AgentRowPrBadge({ session }: { session: SessionView }) {
  const prs = sessionPrs(session)
  const shown = session.pr!
  const many = prs.length > 1
  return (
    <SimpleTooltip
      content={
        many
          ? prBadgeTooltip(prs)
          : `#${shown.number} · ${shown.title} (${prStateLabel(shown.state)})`
      }
      side="right"
    >
      <a
        href={shown.url}
        target="_blank"
        rel="noopener noreferrer"
        aria-label={
          many
            ? `${prAriaLabel(shown.number, shown.state)}, and ${prs.length - 1} more`
            : prAriaLabel(shown.number, shown.state)
        }
        className={cn(
          "inline-flex shrink-0 items-center gap-0.5 rounded px-1 py-0.5 transition-colors",
          prIconClass(shown.state),
          prIconHoverClass(shown.state),
        )}
        onClick={(event) => {
          // `stopPropagation` keeps the click off the row's select
          // handler; `preventDefault` keeps this to ONE tab, since
          // the anchor's `target="_blank"` would open a second.
          event.preventDefault()
          event.stopPropagation()
          window.open(shown.url, "_blank", "noopener")
        }}
      >
        <GitPullRequest className="size-3.5" />
        <span className="text-xs font-medium tabular-nums">
          {many ? `#${shown.number} +${prs.length - 1}` : `#${shown.number}`}
        </span>
      </a>
    </SimpleTooltip>
  )
}
