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
  ChevronDown,
  ChevronRight,
  Folder,
  GitPullRequest,
  Plus,
  SquarePlus,
  SquareTerminal,
  TriangleAlert,
} from "lucide-react"
import type { ComponentProps, CSSProperties, ReactNode } from "react"
import { useLayoutEffect, useRef, useState } from "react"

import { Badge } from "@/components/ui/badge"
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
import { Button } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { EmptyState } from "@/components/ui/empty"
import { InlineCode } from "@/components/ui/inline-code"
import { ScrollList, ScrollListRows } from "@/components/ui/scroll-list"
import { agentRowVisual } from "@/lib/agentRow"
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
import { proseText } from "@/lib/prose"
import {
  MOUSE_DRAG_ACTIVATION,
  TOUCH_DRAG_ACTIVATION,
} from "@/lib/dragActivation"
import { SORT_MODIFIERS } from "@/lib/dragBounds"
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
  foldTerminalRows,
  terminalStateWord,
  type FlatTerminal,
} from "@/lib/flatTerminals"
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
  openAddProject,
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

// Display-only project label: the project's actions live in the agent's ⋯ menu,
// so the row stays one click target. Searched, so a hit gets the match emphasis.
function ProjectTag({ name, query }: { name: string; query: string }) {
  return (
    // Baseline-aligned like every other tag on line two (see RowLineTwo). The
    // glyph is the one thing centered: an icon has no baseline of its own.
    <span className="flex min-w-0 shrink items-baseline gap-1 text-muted-foreground">
      <Folder className="size-3 shrink-0 self-center" />
      <span className="min-w-0 truncate">
        <HighlightedText text={name} query={query} />
      </span>
    </span>
  )
}

// A managed agent whose working copy is gone from disk. It REPLACES the project
// tag rather than joining it: the project is healthy and the agent is not, so a
// row naming the project would say nothing about why the agent cannot run.
function WorkingCopyMissingTag() {
  return (
    <span className="flex min-w-0 shrink items-baseline gap-1 text-destructive">
      <TriangleAlert className="size-3 shrink-0 self-center" />
      <span className="min-w-0 truncate">working copy missing</span>
    </span>
  )
}

// The standalone identity tag, on an agent's row and a terminal's row alike: an
// aria-hidden ✷ plus an sr-only word, in the identity-only dux-standalone token.
// The folder it names is part of the list's search haystack.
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

// `self-center` because line two aligns its text by baseline, and a box with
// no text has no baseline to align: unpinned, the dot sinks to the bottom edge.
function Dot({ className }: { className: string }) {
  return <span className={cn("size-1 shrink-0 self-center rounded-full bg-current opacity-50", className)} />
}

// Line two, shared by the agent row and the terminal row: everything sits on ONE
// text baseline, since a mono label and a sans state word have different ascents.
function RowLineTwo({ children }: { children: ReactNode }) {
  return (
    <span className="flex items-baseline gap-1.5 text-xs text-muted-foreground">
      {children}
    </span>
  )
}

// Line two's tab count, shared by both row kinds, shown only for several tabs.
function RowTabCount({ count }: { count: number }) {
  if (count <= 1) return null
  return (
    <>
      <Dot className="text-muted-foreground" />
      <span className="shrink-0">{count} tabs</span>
    </>
  )
}

// The typing cue: a blinking caret in the typing token, shared by both row kinds.
// Motion-reduce drops the blink and rests the caret fully opaque.
function TypingCaret() {
  return (
    <span
      aria-hidden
      className="inline-block h-3.5 w-0.5 shrink-0 rounded-full bg-dux-typing align-middle motion-safe:animate-typing-caret motion-reduce:opacity-100"
    />
  )
}

// A row label with its first match lit, computed against the DISPLAYED string
// only, the same first range the terminal UI lights.
function HighlightedText({ text, query }: { text: string; query: string }) {
  const range = matchCharRange(text, query)
  return <MatchHighlight text={text} ranges={range ? [range] : []} />
}

// One home for the row's name. It never animates: the working cue is the glyph
// and the state word, so the name stays a single legible run of text.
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

// Cut a search match line to `maxWidth` without losing its lit characters: the
// window slides to keep as much of the match as fits, marks every side it hides
// with `…`, keeps the start whole for early matches and the tail whole for late
// ones, and leaves a line that fits untouched. Mirrors `cut_search_match_line`
// in `crates/dux-tui/src/app/render.rs`.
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
    // Maximize lit graphemes kept, then minimize hidden sides so an early match
    // keeps the start whole and a late match keeps the end whole; ties keep the
    // earliest start, matching the terminal UI's window choice.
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

// The line an agent row adds when the search found it through a pull request or a
// repository, which the row does not otherwise show: dimmer than line two, with the
// matched characters lit through the shared MatchHighlight. Measured against the
// rendered box width so a narrow row cuts around the match instead of letting CSS
// ellipsis drop the words beside the match or the match itself.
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

  // Sub-pixel rounding or an inline <mark> boundary can leave the rendered run
  // 1px wider than Canvas measured; tighten the budget so CSS truncation never
  // clips the lit text or adds a second ellipsis.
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

// The two-line agent row: identity and cues on line one, the location tag, state
// word and tab count on line two. The branch is deliberately absent. Under a search
// that found it through a pull request or a repository, a third line says so.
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
  // The live search query, for the match highlight ("" renders plain).
  query: string
  // The row's id for the search field's active descendant, and whether it is
  // the row Enter there would pick, ringed as if focused.
  pickId?: string
  picked?: boolean
}) {
  const label = sessionLabel(session)
  const agentSelected =
    selectedTarget?.kind === "agent" && selectedTarget.sessionId === session.id
  const { working, dimmed, attention, typing } = agentRowVisual(
    session.status,
    session.working,
    session.needs_attention,
    session.typing,
  )
  const word = stateWord(session)
  // The glyph's frame and the state word, so the word's pulse stays in step
  // with the glyph's bounce when work resumes mid-settle.
  const frameRef = useRef<HTMLSpanElement>(null)
  const wordRef = useRef<HTMLSpanElement>(null)
  useWorkingPulseAnchor(working, frameRef, wordRef)
  // Which thing this agent is IN: its project, or a standalone agent's folder.
  // Tagged so the row picks the glyph without re-deriving the agent kind.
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
    transform: transform
      ? `translate3d(0, ${Math.round(transform.y)}px, 0)`
      : undefined,
    transition,
    opacity: isDragging ? 0.6 : undefined,
  }
  const dragProps = sortable ? { ...attributes, ...listeners } : {}

  return (
    // While dragging, the row visibly LIFTS (shadow + stacking) so a touch
    // hold that armed the drag reads as "grabbed" before the finger moves.
    <div
      ref={setNodeRef}
      style={style}
      data-sidebar-row={agentRowKey(session.id)}
      className={cn("flex flex-col", isDragging && "z-10 rounded-md shadow-lg")}
    >
      <div
        className={cn(
          // The wrapper owns the highlight so it spans both lines and the trailing
          // ⋯; the button below is transparent and fills the row.
          "relative flex items-stretch rounded-md pr-1 transition-colors",
          REVEAL_ROW,
          "hover:bg-sidebar-accent hover:text-sidebar-accent-foreground",
          agentSelected && "bg-sidebar-accent text-sidebar-accent-foreground",
          picked && ACTIVE_ROW_RING,
        )}
      >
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
              aria-label={attention ? "Needs attention" : undefined}
              className="mt-0.5 inline-flex shrink-0"
            >
              {/* `working` is already resolved through the ladder, so a higher
                  state taking over is a stop like any other: the pulse yields,
                  the glyph lands at rest, and only then does the attention
                  look ease in. The label above is there at once. */}
              <WorkingGlyph
                mark={providerMarkForSession(
                  bootstrap?.provider_drop_paste,
                  session,
                  pendingSlotTab,
                )}
                working={working}
                look={
                  attention
                    ? "text-cyan-100 motion-safe:animate-attention-pulse motion-reduce:animate-none"
                    : "text-sidebar-accent-foreground"
                }
                frameRef={frameRef}
                className="size-4.5"
              />
            </span>
            <span className="flex min-w-0 flex-1 flex-col gap-0.5">
              {/* Line one: name + PR + time. */}
              <span className="flex items-center gap-2">
                <RowName text={label} query={query} />
                {session.pr ? <AgentRowPrBadge session={session} /> : null}
                {/* Typing cue: the violet caret, kept as the RIGHTMOST indicator so
                    its position is stable whether or not a PR badge is shown (the PR
                    sits to its left). The working pulse is suppressed while
                    typing, so this is the sole cue. */}
                {typing ? <TypingCaret /> : null}
              </span>
              {/* Line two: display-only project + state word + tabs, through the
                  shared RowLineTwo the terminal row uses too. */}
              <RowLineTwo>
                {copyMissing ? (
                  <WorkingCopyMissingTag />
                ) : location.kind === "folder" ? (
                  <StandaloneTag label={location.label} query={query} />
                ) : (
                  <ProjectTag name={projectName} query={query} />
                )}
                <Dot className="text-muted-foreground" />
                {/* Keyed on the label so a state change (Working ⇄ Idle ⇄ Detached
                    …) remounts the span and replays the one-shot fade instead of
                    snapping the text. */}
                <RowStateWord
                  key={word.label}
                  ref={wordRef}
                  word={word}
                  working={working}
                />
                {/* No branch here: a drifted agent would put a
                    long mono branch inline on every row, noise, and worst on a
                    tablet. The branch's one home is the top bar's
                    branch chip (InsetHeader), which shows the CURRENT branch and
                    carries the drift note on hover. The branch stays searchable
                    (lib/agentSearch.ts still matches on it); a branch-only query
                    simply highlights nothing visible. */}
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
          {/* THE PANE'S ONE MENU, at the row's anchor. The same body the
              desktop pane header's `⋯` and the phone's flap open, so an agent's
              menu is one menu a user learns once, in whichever place they
              reached it from. Its INPUT group is still one home at a time: what
              the group holds is the pane's own published answer, not something
              this anchor decides. */}
          <DropdownMenuContent side="right" align="start">
            <PaneMenuBody
              subject={{ kind: "agent", session }}
              // No Settings drill at a row: both shells that render this list
              // keep a cog on screen outside this menu.
              settingsDrill={false}
            />
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
    </div>
  )
}

// The two-line terminal row, mirroring the agent row's shape: line two is
// `↳ {ownerLabel} · {stateWord}`, with the standalone star in place of the arrow,
// then the tab count when the row has several.
function TerminalFlatRow({
  entry: { terminal, siblings, owner, ownerLabel },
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
  // The live search query, for the match highlight ("" renders plain).
  query: string
  // The row's id for the search field's active descendant, and whether it is
  // the row Enter there would pick, ringed as if focused.
  pickId?: string
  picked?: boolean
}) {
  // An idle terminal reads a plain "Terminal" here; a running one shows its
  // foreground app. `terminalTitle` still names it for the other surfaces.
  const title =
    terminalForeground(terminal) === null
      ? "Terminal"
      : terminalTitle(terminal, siblings)
  // The same working cue as the agent row, and only while streaming and NOT
  // typing (typing owns the caret) so the two read apart.
  const working = terminal.working && !terminal.typing
  const word = terminalStateWord(terminal)
  const tabCount = terminal.row?.tab_count ?? 1
  const frameRef = useRef<HTMLSpanElement>(null)
  const wordRef = useRef<HTMLSpanElement>(null)
  useWorkingPulseAnchor(working, frameRef, wordRef)

  // Whether this row wears the standalone star instead of the owned-by arrow,
  // decided by the exhaustive owner matcher so a new owner kind must answer.
  const isStandalone = matchOwner(owner, {
    session: () => false,
    project: () => false,
    standalone: () => true,
  })

  // Whole-row drag: `useSortable`'s listeners go on the select button, whose 6px
  // activation keeps a plain click a select, and the wrapper is Y-locked.

  const { attributes, listeners, setNodeRef, transform, transition, isDragging } =
    useSortable({ id: terminalRowKey(terminal) })
  const style: CSSProperties = {
    transform: transform
      ? `translate3d(0, ${Math.round(transform.y)}px, 0)`
      : undefined,
    transition,
    opacity: isDragging ? 0.6 : undefined,
  }
  const dragProps = sortable ? { ...attributes, ...listeners } : {}

  return (
    <div
      ref={setNodeRef}
      style={style}
      data-sidebar-row={terminalRowKey(terminal)}
      className={cn(
        "relative flex items-stretch rounded-md pr-1 transition-colors",
        REVEAL_ROW,
        "hover:bg-sidebar-accent hover:text-sidebar-accent-foreground",
        active && "bg-sidebar-accent text-sidebar-accent-foreground",
        picked && ACTIVE_ROW_RING,
        // The same drag-lift cue as the agent row wrapper.
        isDragging && "z-10 shadow-lg",
      )}
    >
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
            {/* The owner tag mirrors the agent row's project tag: which owner
                this terminal belongs to, then its colored state word. A
                STANDALONE terminal has no owner, so it wears the shared
                standalone star over its directory instead, the same tag a
                standalone agent's row wears; owned terminals keep the ↳
                arrow, where it means "owned by". */}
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
        {/* THE PANE'S ONE MENU, at the row's anchor: the same body the desktop
            pane header's `⋯` and the phone flap's open for this terminal, so a
            terminal's menu is one menu learned once. Its INPUT group is still
            one home at a time, because what the group holds is the pane's own
            published answer rather than something this anchor decides. */}
        <DropdownMenuContent side="right" align="start">
          <PaneMenuBody
            subject={{ kind: "terminal", terminalId: terminal.id, owner }}
            // The agent row's answer, for the same reason: a row's surrounding
            // chrome carries the cog on both form factors.
            settingsDrill={false}
          />
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  )
}

// The Quiet tail: detached and exited agents, open only while the whole workspace
// is dormant. Search auto-expand is derived, never a write to the collapse preference.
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
  // From `useQuietTailOpen`, held by the list, which needs to know which rows
  // the search can reach.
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
        {/* Right after the word; right edges carry controls only. The Inactive
            divider deliberately gains NO button beside it: there is no such
            thing as creating a dormant agent. */}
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

// Whether the Quiet tail is open, and its toggle.
function useQuietTailOpen({
  query,
  searchHit,
  anyActive,
}: {
  query: string
  searchHit: boolean
  // Whether ANY agent in the workspace is active (pre-search, whole list).
  anyActive: boolean
}) {
  // Auto-managed until the user toggles by hand: a wholly-dormant workspace opens
  // the tail. `null` is still automatic; the choice mirrors to lib/quietTailChoice.ts.
  const [manual, setManual] = useState<boolean | null>(quietTailManualChoice())
  const setManualChoice = (next: boolean) => {
    setQuietTailManualChoice(next)
    setManual(next)
  }
  const open = manual ?? !anyActive
  // The NORMALIZED query under which the user collapsed a search-expanded tail,
  // inert once that query changes, so a case variant cannot resurrect it.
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
      // Collapsing while the search holds the section open records the dismissal
      // for this normalized query; the base state collapses too.
      if (forcedOpen) setDismissedQuery(normalizedQuery)
      setManualChoice(false)
    } else {
      setDismissedQuery(null)
      setManualChoice(true)
    }
  }
  return { open: effectiveOpen, toggle }
}

// The sort control: a small dropdown listing the flat-list sort options. Default
// "active first"; "manual" is the only mode that enables drag-reorder.
const SORT_KEYS: FlatSortKey[] = ["active", "updated", "created", "name", "manual"]

// One height token for every control in the list's header, set explicitly rather
// than inherited, and lifted to the 40px floor where a finger is the pointer.
const HEADER_CONTROL_SIZING = "h-7 max-md:min-h-10 pointer-coarse:min-h-10"

function SortControl() {
  const agentSort = agentSortValue(useDux())
  // The trigger is static, so the checkmark in the menu is where the active mode
  // is legible. `name_desc` is never offered here, so its row shows only while active.
  const keys: FlatSortKey[] =
    agentSort === "name_desc" ? [...SORT_KEYS, "name_desc"] : SORT_KEYS
  return (
    <DropdownMenu>
      <SimpleTooltip content={`Sorted by ${FLAT_SORT_LABELS[agentSort]}`}>
        {/* The trigger reads "Sort" and never the mode name: the full label
            overflows a narrow sidebar and wraps, and a control that changes
            width when you use it is its own small annoyance. The mode lives in
            the tooltip and the menu instead. It takes the 40px floor on a
            phone through the shared header sizing token. */}
        <DropdownMenuTrigger
          render={
            <button
              type="button"
              className={cn(
                "flex items-center gap-1.5 rounded-md border border-border/60 bg-input/30 px-2 text-xs text-muted-foreground transition-colors hover:border-border hover:bg-input/60 hover:text-foreground data-[popup-open]:border-border data-[popup-open]:bg-input/60 data-[popup-open]:text-foreground",
                HEADER_CONTROL_SIZING,
              )}
              aria-label="Sort agents"
            />
          }
        >
          <ArrowDownWideNarrow className="size-3 shrink-0" />
          {/* At the narrowest sidebar the word goes and the glyphs stay, so the
              section title keeps its full width beside the trigger; the
              accessible name and the tooltip still say what it is. */}
          <span className="text-foreground/90 @max-[15rem]/list-header:hidden">Sort</span>
          <ChevronDown className="size-3 shrink-0 opacity-60" />
        </DropdownMenuTrigger>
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

// How a search query matches this agent, or null when it hides it. Each agent is
// matched against its own searchable location, so typing part of a project name or a
// standalone agent's folder finds it.
function sessionMatch(
  session: SessionView,
  projectName: (id: string) => string,
  query: string,
): AgentMatch | null {
  return sessionSearchMatch(session, agentSearchLocation(session, projectName), query)
}

// The rows a search finds, with agents found only through a pull request's repository
// moved after the rest; each group keeps its usual order. `moved` says whether that put
// any row out of its usual order.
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

// Which of the list's two blank screens is on, and what the onboarding one's
// hero button offers. A workspace with nothing in it beats an empty search
// result, so both flags are reported and the list decides in that order.
interface FlatListEmptyState {
  // The empty workspace: nothing to show whatever the search box says.
  nothing: boolean
  // Rows exist, but the query hides every one of them.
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
  const agentSort = agentSortValue(dux)
  const query = rawAgentSearch ?? ""
  const rawSessions = spine?.sessions ?? []
  const rawProjects = spine?.projects ?? []
  const { projectName } = partitionProjects(spine?.sidebar, rawProjects, rawSessions)
  // Every drag still in flight laid over the spine, so the order on screen is
  // the dropped one until the server confirms it.
  const { sessions, terminals } = overlaidListInputs({
    sessions: rawSessions,
    terminals: spine?.terminals ?? [],
    pendingAgentOrder: dux.pendingAgentOrder,
    pendingTerminalOrder: dux.pendingTerminalOrder,
    pendingTerminalPlacement: dux.pendingTerminalPlacement,
  })
  // One entry per terminal row, so a row of several tabs sorts and shows once;
  // the drop plan still reads every terminal, which the server's order names.
  const listTerminals = foldTerminalRows(terminals)
  const { main, inactive } = orderFlatRows(sessions, listTerminals, agentSort)
  const decorated = new Map(
    assembleFlatTerminals(listTerminals, sessions, rawProjects, projectName).map(
      (entry) => [entry.terminal.id, entry],
    ),
  )
  // A terminal row matches when any of its tabs does.
  const rowMatch = (row: FlatRow): AgentMatch | null => {
    if (row.kind === "agent") return sessionMatch(row.session, projectName, query)
    const entry = decorated.get(row.terminal.id)!
    const rowId = entry.terminal.row?.id
    const tabs = rowId === undefined ? [entry.terminal] : terminalRowTabs(terminals, rowId)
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
    listTerminals,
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
  }
}

// A row Enter in the search field can pick.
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
    listTerminals,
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
  } = flatAgentListModel(dux)
  const agentSearch = query
  // A newly selected row is scrolled into view, a just-created one as soon as
  // its row arrives, so a launch never happens out of sight below the fold.
  const selectedKey = selectedRowKey(selectedTarget, terminals)
  const revealRef = useRevealSelectedRow(selectedKey)
  // Mouse drags on a 6px pull; touch drags on a HOLD, or it fights the list's
  // scroll gesture. The values live in lib/dragActivation.ts.
  const sensors = useSensors(
    useSensor(MouseSensor, { activationConstraint: MOUSE_DRAG_ACTIVATION }),
    useSensor(TouchSensor, { activationConstraint: TOUCH_DRAG_ACTIVATION }),
  )

  const quietTail = useQuietTailOpen({
    query,
    // A live query with a quiet hit derives the section open (see the
    // QuietTail doc); an empty query never forces anything.
    searchHit: query.trim() !== "" && visibleQuiet.length > 0,
    // Keyed on every agent, not the filtered rows: a search that hides every
    // active agent must not resurrect the auto-open. Agents alone, as in the
    // terminal UI: a running terminal does not hide a dormant workspace.
    anyActive: sessions.some((session) => !isQuietSession(session)),
  })
  // Enter in the search field selects a row the way a click would, so it walks
  // only the rows on screen, in the order they are shown.
  const searchPick = useSearchPick<SearchPickRow>({
    query,
    items: [
      ...visibleMain.map(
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

  // Move the dragged row to the slot the active sort DISPLAYS, over the complete
  // row order and never the search-filtered subset. An agent moves among the
  // agents; a terminal is placed after the agent row above where it landed, or
  // first. A drag is an explicit request for manual control, so a drop out of a
  // computed sort flips the sort to manual and the dropped position sticks.
  // While the search shows rows out of their usual order, a drop is refused: the move
  // is worked out on the usual order, so it would not land where the person aimed it.
  function handleDragEnd(event: DragEndEvent) {
    const { active, over } = event
    if (!over) return
    if (searchMovedRows) {
      notifyInfo(REORDER_REFUSED_DURING_SEARCH)
      return
    }
    const plan = planListDrop(
      listDragBaseline(sessions, listTerminals, agentSort),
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
      {/* Header: the section word on the left, the section's own controls
          (sort) at the right edge, then search. px-2 matches the sidebar header
          (the logo row's p-2) and the list below, so the search box and the
          agent rows share one inset and none of it hugs the edge. */}
      <div className="flex flex-col gap-2 px-2 pt-2 pb-3">
        <div className="@container/list-header flex items-center gap-2">
          <span className="min-w-0 flex-1 truncate text-sm font-semibold">
            Agents &amp; Terminals
          </span>
          {/* Sort rides the same gate as the list it sorts: with no row there
              is nothing to order, and the empty state below carries its own
              hero button. Creating lives behind the launcher corner, so the
              header carries no + of its own. */}
          {hasRows ? (
            <div className="ml-auto flex shrink-0 items-center gap-2">
              <SortControl />
            </div>
          ) : null}
        </div>
        <SearchField
          value={agentSearch}
          onChange={setAgentSearch}
          label="Search agents and terminals"
          {...searchPick.fieldProps}
        />
      </div>

      <ScrollList
        scroll="own"
        height="fill"
        scrollbar="hidden"
        inset="pane"
        scrollerRef={revealRef}
      >
        {nothing ? (
          <EmptyState
            size="section"
            icon={<Bot />}
            title="No agents yet"
            // The button below flips on an empty workspace and this sentence
            // does not: it reads true either way.
            description="Pick a project and dux gives the agent its own worktree."
            // A real button, not a sentence pointing at one elsewhere: an empty
            // workspace is exactly where the next click should be on screen. It
            // doubles with the launcher corner's New agent…, which is accepted:
            // the duplicate costs a tap nobody needs, while the missing one
            // costs a hunt.
            //
            // On a confirmed-empty workspace it flips to Add project through the
            // pure helper in lib/launcherVerb.ts. max-md:min-h-11 is the touch
            // floor, matching the launcher.
            actions={
              <Button
                variant="outline"
                size="sm"
                className="max-md:min-h-11"
                onClick={
                  emptyVerbIsAddProject
                    ? openAddProject
                    : () => openNewAgentPicker("new")
                }
              >
                {emptyVerbIsAddProject ? <SquarePlus /> : <Plus />}
                {emptyVerbIsAddProject ? "Add project" : "New agent"}
              </Button>
            }
          />
        ) : nothingMatches ? (
          <EmptyState size="compact" title={<>Nothing matches <InlineCode>{query}</InlineCode>.</>} />
        ) : (
          <>
            {/* One context over every row of the main bucket, agents and
                terminals alike: they sort together, so they drag together. */}
            <DndContext
              sensors={sensors}
              modifiers={SORT_MODIFIERS}
              collisionDetection={closestCenter}
              onDragEnd={handleDragEnd}
            >
              <SortableContext
                items={visibleMain.map(flatRowKey)}
                strategy={verticalListSortingStrategy}
              >
                <ScrollListRows gap="normal" semantics="none">
                  {visibleMain.map((row) => {
                    const key = flatRowKey(row)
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

// The row's pull-request badge. One pull request keeps the `#N` it always
// had; with several, the glyph carries the count, colored by the shown one.
// Either way a click opens the shown pull request, and the tooltip says how
// many more the banner steps through.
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
          {many ? prs.length : `#${shown.number}`}
        </span>
      </a>
    </SimpleTooltip>
  )
}
