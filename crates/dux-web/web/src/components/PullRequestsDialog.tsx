import { useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react"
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
  ArrowDown,
  ArrowDownWideNarrow,
  ArrowUp,
  ArrowUpToLine,
  Check,
  ChevronDown,
  ChevronRight,
  ExternalLink,
  Eye,
  EyeOff,
  GitBranch,
  GitPullRequest,
  GripVertical,
  Plus,
  Unlink,
} from "lucide-react"

import { Badge } from "@/components/ui/badge"
import { EllipsisMenuTrigger } from "@/components/EllipsisMenuTrigger"
import { ROW_BOX } from "@/components/ellipsisPlacements"
import { ErrorLine } from "@/components/ErrorLine"
import { Modal, useModalLifetime } from "@/components/modal"
import { Button } from "@/components/ui/button"
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { EmptyState, ListLine } from "@/components/ui/empty"
import { InlineCode } from "@/components/ui/inline-code"
import { ScrollList, ScrollListRows } from "@/components/ui/scroll-list"
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { useIsMobile } from "@/hooks/use-mobile"
import { usePrefersReducedMotion } from "@/hooks/use-reduced-motion"
import { sessionLabel } from "@/lib/agentWorkspace"
import { MOUSE_DRAG_ACTIVATION, TOUCH_DRAG_ACTIVATION } from "@/lib/dragActivation"
import { SORT_MODIFIERS } from "@/lib/dragBounds"
import {
  prActivity,
  prIconClass,
  prKeyOf,
  prName,
  prOrigin,
  prRowAction,
  prStateLabel,
  samePrKey,
  sessionPrs,
} from "@/lib/pr"
import { moveItem } from "@/lib/reorder"
import { sessionsApi } from "@/lib/sessionsApi"
import {
  closePullRequests,
  detachPullRequest,
  hidePullRequest,
  movePullRequest,
  openAttachPullRequest,
  reorderPullRequests,
  setPullRequestSort,
  showPullRequest,
  useDux,
} from "@/lib/store"
import { REVEAL_ROW } from "@/lib/hoverReveal"
import type { PrBranchesView, PrKeyView, PrView, SessionView } from "@/lib/types"
import { cn } from "@/lib/utils"

// The toolbar's one height token: the view switch and the Sort control sit
// side by side at it, lifted to the touch floor on a coarse pointer.
const HEADER_HEIGHT = "h-9 pointer-coarse:h-10"
// A view tab fills its list beside a mouse and takes the 40px floor under a
// finger. The selected one is a filled segment in the foreground tone, which
// the primitive's own faint tint does not read as on this dialog's surface.
const VIEW_TRIGGER =
  "pointer-coarse:h-10 data-active:bg-foreground data-active:text-background dark:data-active:bg-foreground dark:data-active:text-background data-active:hover:text-background dark:data-active:hover:text-background"

type View = "prs" | "branches"

// Every pull request an agent has, in two views: the list in the agent's order
// with a way to hide, detach, reorder and show again, and the branch log that
// says which branch each was found on. Keyed to its agent, so it closes itself
// when the agent leaves the spine.
export function PullRequestsDialog() {
  const open = useDux().pullRequestsTarget !== null
  const life = useModalLifetime(open)
  // Keyed by the open, so each one starts on the pull requests view.
  return life.mounted ? (
    <PullRequests key={life.epoch} open={open} onClosed={life.onClosed} />
  ) : null
}

function PullRequests({ open, onClosed }: { open: boolean; onClosed: () => void }) {
  const { pullRequestsTarget, spine, bootstrap } = useDux()
  const phone = useIsMobile()
  // The agent this open is about, as last seen: kept while the close animates
  // and once the agent has left the spine.
  const [targetId] = useState(pullRequestsTarget)
  const live = spine?.sessions.find((s) => s.id === targetId)
  const [last, setLast] = useState(live)
  if (live !== undefined && live !== last) setLast(live)
  const session = live ?? last
  const [view, setView] = useState<View>("prs")
  const branches = useBranches(targetId, session?.pr_revision ?? 0)
  // Focused on open, so the arrow keys switch the views from the first moment.
  const prsTab = useRef<HTMLButtonElement | null>(null)
  if (session === undefined) {
    // The agent was gone before the dialog opened; it closes as it would had
    // the agent left while it was open.
    return (
      <Modal
        kind="report"
        open={open}
        vanished
        onClose={closePullRequests}
        onClosed={onClosed}
        title="Pull requests"
      />
    )
  }
  const name = sessionLabel(session)
  const visible = sessionPrs(session)
  const hidden = session.prs_hidden ?? []
  const manual = session.pr_sort === "manual"
  const canAttach = bootstrap?.gh_available ?? false

  return (
    <Modal
      kind="report"
      open={open}
      vanished={open && live === undefined}
      onClose={closePullRequests}
      onClosed={onClosed}
      size="w640"
      // Hung from its top, so a view whose list is shorter or longer grows the
      // card downward instead of moving its header.
      anchor="top"
      initialFocus={prsTab}
      title="Pull requests"
      description={
        // Both views' sentences share one cell, the other one unseen, so
        // switching views never changes the header's height.
        <span className="grid">
          <span
            className={cn("col-start-1 row-start-1", view !== "prs" && "invisible")}
            aria-hidden={view !== "prs" || undefined}
          >
            Found on the branches <InlineCode>{name}</InlineCode> has been on,
            plus the ones you attached.{" "}
            {manual
              ? "In your order; the first one is what the banner shows. New ones found later go after yours."
              : "Open ones come first, newest first, and the first one is what the banner shows."}
          </span>
          <span
            className={cn("col-start-1 row-start-1", view !== "branches" && "invisible")}
            aria-hidden={view !== "branches" || undefined}
          >
            Every branch <InlineCode>{name}</InlineCode> has had checked out
            in its worktree, the current one first and then the newest, with
            the pull requests found for each.
          </span>
        </span>
      }
      toolbar={
        <div className="flex items-center gap-2">
          <Tabs
            value={view}
            onValueChange={(v) => setView(v as View)}
            className="min-w-0 flex-1"
          >
            {/* Under a finger the list drops its inset so each trigger reaches
                the 40px floor while the list stays at Sort's height. */}
            <TabsList className="w-full group-data-horizontal/tabs:h-9 pointer-coarse:p-0 pointer-coarse:group-data-horizontal/tabs:h-10">
              <TabsTrigger value="prs" ref={prsTab} className={VIEW_TRIGGER}>
                <GitPullRequest />
                Pull requests
                <span className="tabular-nums opacity-70">{visible.length}</span>
              </TabsTrigger>
              <TabsTrigger value="branches" className={VIEW_TRIGGER}>
                <GitBranch />
                Branches
                {branches.data ? (
                  <span className="tabular-nums opacity-70">
                    {branches.data.branches.length}
                  </span>
                ) : null}
              </TabsTrigger>
            </TabsList>
          </Tabs>
          {/* Sort orders the pull requests view and nothing in the other. */}
          {view === "prs" ? (
            <SortControl sessionId={session.id} manual={manual} phone={phone} />
          ) : null}
        </div>
      }
      actions={[
        {
          label: "Attach pull request…",
          tone: "plain",
          icon: Plus,
          onSelect: () => openAttachPullRequest(session.id),
          disabledReason: canAttach ? null : "Attaching needs a signed-in gh.",
        },
      ]}
    >
      <ScrollList scroll="enclosing">
        {view === "prs" ? (
          <PullRequestsView
            session={session}
            name={name}
            visible={visible}
            hidden={hidden}
          />
        ) : (
          <BranchesView
            prs={[...visible, ...hidden]}
            hidden={hidden}
            branches={branches}
          />
        )}
      </ScrollList>
    </Modal>
  )
}

// The order control, modelled on the agents pane's Sort: a static trigger,
// with the active mode marked in its menu.
// On a phone the word goes, so the row fits the narrowest screen beside the two
// view tabs, whose counts are data and stay.
function SortControl({
  sessionId,
  manual,
  phone,
}: {
  sessionId: string
  manual: boolean
  phone: boolean
}) {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <Button
            variant="outline"
            aria-label="Sort pull requests"
            className={cn("shrink-0", HEADER_HEIGHT)}
          />
        }
      >
        <ArrowDownWideNarrow />
        {phone ? null : "Sort"}
        <ChevronDown className="opacity-60" />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end">
        <DropdownMenuItem onClick={() => setPullRequestSort(sessionId, "automatic")}>
          {manual ? <span className="size-4" /> : <Check />}
          Automatic
        </DropdownMenuItem>
        <DropdownMenuItem onClick={() => setPullRequestSort(sessionId, "manual")}>
          {manual ? <Check /> : <span className="size-4" />}
          Manual
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

function keyId(key: PrKeyView): string {
  return `${key.host}/${key.owner_repo}#${key.number}`
}

function PullRequestsView({
  session,
  name,
  visible,
  hidden,
}: {
  session: SessionView
  name: string
  visible: PrView[]
  hidden: PrView[]
}) {
  // A drop is shown at once, ahead of the server: the order it left, tied to
  // the revision it was made against. A new revision means the server has
  // answered (or something else changed the list), and its order wins again.
  const [dropped, setDropped] = useState<{ revision: number; ids: string[] } | null>(
    null,
  )
  const revision = session.pr_revision ?? 0
  const sensors = useSensors(
    useSensor(MouseSensor, { activationConstraint: MOUSE_DRAG_ACTIVATION }),
    useSensor(TouchSensor, { activationConstraint: TOUCH_DRAG_ACTIVATION }),
  )
  const keyed = visible.flatMap((pr) => {
    const key = prKeyOf(pr)
    return key ? [{ pr, key, id: keyId(key) }] : []
  })
  const serverIds = keyed.map((row) => row.id)
  const ids =
    dropped && dropped.revision === revision && dropped.ids.length === serverIds.length
      ? dropped.ids
      : serverIds
  const byId = new Map(keyed.map((row) => [row.id, row]))
  const rows = ids.flatMap((id) => {
    const row = byId.get(id)
    return row ? [row] : []
  })

  function handleDragEnd(event: DragEndEvent) {
    const { active, over } = event
    if (!over) return
    const next = moveItem(ids, String(active.id), String(over.id))
    if (next === ids) return
    setDropped({ revision, ids: next })
    const order = next.flatMap((id) => {
      const row = byId.get(id)
      return row ? [row.key] : []
    })
    void reorderPullRequests(session.id, order).then((ok) => {
      if (!ok) setDropped(null)
    })
  }

  if (visible.length === 0 && hidden.length === 0) {
    return (
      <EmptyState
        size="compact"
        title={
          <>
            No pull requests yet. dux looks on every branch{" "}
            <InlineCode>{name}</InlineCode> has been on, every few minutes.
          </>
        }
      />
    )
  }

  return (
    <div data-testid="pull-requests-list" className={LIST}>
      <DndContext
        sensors={sensors}
        modifiers={SORT_MODIFIERS}
        collisionDetection={closestCenter}
        onDragEnd={handleDragEnd}
      >
        <SortableContext items={ids} strategy={verticalListSortingStrategy}>
          <ScrollListRows gap="normal" semantics="list">
            {rows.map((row, index) => (
              <SortablePrRow
                key={row.id}
                id={row.id}
                pr={row.pr}
                sessionId={session.id}
                prKey={row.key}
                first={index === 0}
                last={index === rows.length - 1}
              />
            ))}
          </ScrollListRows>
        </SortableContext>
      </DndContext>
      {hidden.length > 0 ? (
        <HiddenSection sessionId={session.id} hidden={hidden} />
      ) : null}
    </div>
  )
}

// Both views' lists. The modal's body is what scrolls, with its own padding
// between the scrollbar and the rows' trailing controls.
const LIST = "flex flex-col gap-1"

function PrRowText({ pr, muted = false }: { pr: PrView; muted?: boolean }) {
  const tone = prIconClass(pr.state)
  const origin = prOrigin(pr)
  const activity = prActivity(pr)
  return (
    <>
      {/* On a phone the grip holds the leading slot, and the state is still
        * the colored name and the first word under the title. */}
      <GitPullRequest
        className={cn("size-4 shrink-0 max-md:hidden", tone, muted && "opacity-60")}
      />
      <span className="flex min-w-0 flex-1 flex-col gap-0.5">
        <span className="flex min-w-0 items-center gap-2">
          <span className={cn("shrink-0 font-semibold", tone, muted && "opacity-60")}>
            {prName(pr)}
          </span>
          <span className={cn("min-w-0 truncate", muted && "text-muted-foreground")}>
            {pr.title}
          </span>
          {(pr.attached ?? pr.overridden) ? (
            // On a phone the details already say "attached by you" when that
            // is all it is, and the title needs the width more.
            <Badge
              variant="muted"
              size="sm"
              className={origin?.kind === "attached" ? "max-md:hidden" : undefined}
            >
              Attached
            </Badge>
          ) : null}
        </span>
        {/* One line, whatever the width: the branch name is what gives way,
          * and each separator travels with the detail after it so none is
          * ever left at a line's end. */}
        <span
          data-slot="pr-details"
          className={cn(
            "flex min-w-0 items-center gap-1.5 text-xs whitespace-nowrap text-muted-foreground",
            muted && "opacity-80",
          )}
        >
          <span className={cn("shrink-0", tone)}>{prStateLabel(pr.state)}</span>
          {origin?.kind === "branch" ? (
            <Detail shrink>
              <GitBranch className="size-3 shrink-0" />
              <span className="truncate">{origin.name}</span>
            </Detail>
          ) : origin?.kind === "attached" ? (
            <Detail>attached by you</Detail>
          ) : null}
          {/* On a phone the state and the branch are what the line keeps. */}
          {activity ? <Detail className="max-md:hidden">{activity}</Detail> : null}
        </span>
      </span>
    </>
  )
}

function Detail({
  children,
  shrink = false,
  className,
}: {
  children: ReactNode
  shrink?: boolean
  className?: string
}) {
  return (
    <span
      data-slot="pr-detail"
      className={cn("inline-flex items-center gap-1.5", shrink ? "min-w-0" : "shrink-0", className)}
    >
      <span aria-hidden>•</span>
      <span className={cn("inline-flex items-center gap-1", shrink && "min-w-0")}>{children}</span>
    </span>
  )
}

// One draggable row. The drag starts on the grip alone, so the row's text can
// be selected and its `⋯` pressed without arming it.
function SortablePrRow({
  id,
  pr,
  prKey,
  sessionId,
  first,
  last,
}: {
  id: string
  pr: PrView
  prKey: PrKeyView
  sessionId: string
  first: boolean
  last: boolean
}) {
  const {
    attributes,
    listeners,
    setNodeRef,
    setActivatorNodeRef,
    transform,
    transition,
    isDragging,
  } = useSortable({ id })
  const reducedMotion = usePrefersReducedMotion()
  const style: CSSProperties = {
    // Vertical reorder list: lock the drag to the Y axis.
    transform: transform ? `translate3d(0, ${Math.round(transform.y)}px, 0)` : undefined,
    // An inline transition outranks any `motion-reduce:` class, so it goes here.
    transition: reducedMotion ? undefined : transition,
  }
  return (
    <li
      ref={setNodeRef}
      style={style}
      className={cn(
        REVEAL_ROW, "flex items-center gap-2 rounded-lg px-1 py-1.5 hover:bg-muted/50",
        isDragging && "z-10 bg-muted shadow-lg",
      )}
    >
      <button
        type="button"
        ref={setActivatorNodeRef}
        {...attributes}
        {...listeners}
        aria-label={`Drag ${prName(pr)}`}
        className={cn(
          "flex shrink-0 cursor-grab touch-manipulation items-center justify-center rounded-md text-muted-foreground hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
          ROW_BOX.slim,
        )}
      >
        <GripVertical className="size-4" />
      </button>
      <PrRowText pr={pr} />
      <RowMenu pr={pr} prKey={prKey} sessionId={sessionId} first={first} last={last} />
    </li>
  )
}

function RowMenu({
  pr,
  prKey,
  sessionId,
  first,
  last,
}: {
  pr: PrView
  prKey: PrKeyView
  sessionId: string
  first: boolean
  last: boolean
}) {
  const action = prRowAction(pr)
  return (
    <DropdownMenu>
      <EllipsisMenuTrigger
        placement="row"
        reveal="hover-or-focus"
        fit="slim"
        aria-label={`Actions for ${prName(pr)}`}
      />
      <DropdownMenuContent align="end">
        <DropdownMenuItem
          render={<a href={pr.url} target="_blank" rel="noopener noreferrer" />}
        >
          <ExternalLink />
          Open on GitHub
        </DropdownMenuItem>
        {first ? null : (
          <>
            <DropdownMenuItem onClick={() => movePullRequest(sessionId, prKey, "top")}>
              <ArrowUpToLine />
              Move to top
            </DropdownMenuItem>
            <DropdownMenuItem onClick={() => movePullRequest(sessionId, prKey, "up")}>
              <ArrowUp />
              Move up
            </DropdownMenuItem>
          </>
        )}
        {last ? null : (
          <DropdownMenuItem onClick={() => movePullRequest(sessionId, prKey, "down")}>
            <ArrowDown />
            Move down
          </DropdownMenuItem>
        )}
        <DropdownMenuSeparator />
        {/* Neither confirms: Hide comes back from the Hidden section and a
          * detached pull request is attached again from this dialog. */}
        {action === "detach" ? (
          <DropdownMenuItem onClick={() => detachPullRequest(sessionId, prKey)}>
            <Unlink />
            Detach
          </DropdownMenuItem>
        ) : (
          <DropdownMenuItem onClick={() => hidePullRequest(sessionId, prKey)}>
            <EyeOff />
            Hide
          </DropdownMenuItem>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

function HiddenSection({ sessionId, hidden }: { sessionId: string; hidden: PrView[] }) {
  return (
    <Collapsible className="mt-1">
      <CollapsibleTrigger
        render={
          <button
            type="button"
            className="group/hidden flex h-8 items-center gap-1.5 rounded-md px-2 text-sm text-muted-foreground hover:text-foreground pointer-coarse:h-10"
          />
        }
      >
        <ChevronRight className="size-4 transition-transform group-data-[panel-open]/hidden:rotate-90 motion-reduce:transition-none" />
        Hidden
        <Badge variant="muted" size="sm">
          {hidden.length}
        </Badge>
      </CollapsibleTrigger>
      <CollapsibleContent>
        <ScrollListRows gap="normal" semantics="list">
          {hidden.map((pr) => {
            const key = prKeyOf(pr)
            return (
              <li key={pr.url} className="flex items-center gap-2 rounded-lg px-1 py-1.5">
                {/* Stands in for the grip, so hidden rows line up with the
                  * shown ones above. */}
                <span aria-hidden className={ROW_BOX.slim} />
                {/* Show again goes under the text once the two no longer fit
                  * side by side, rather than squeezing the title. */}
                <div className="flex min-w-0 flex-1 flex-wrap items-center justify-end gap-2">
                  <div className="flex min-w-48 flex-1 basis-48 items-center gap-2">
                    <PrRowText pr={pr} muted />
                  </div>
                  {pr.hidden_reason === "finished" ? (
                    <span className="basis-full text-xs text-muted-foreground">
                      Hidden because it is finished; Hide finished pull requests is on.
                    </span>
                  ) : key ? (
                    <Button
                      variant="outline"
                      className="h-8 shrink-0 pointer-coarse:h-10"
                      onClick={() => showPullRequest(sessionId, key)}
                    >
                      <Eye />
                      Show again
                    </Button>
                  ) : null}
                </div>
              </li>
            )
          })}
        </ScrollListRows>
      </CollapsibleContent>
    </Collapsible>
  )
}

type BranchesState = { data: PrBranchesView | null; error: string | null }

// The branch log, read while the dialog is open and read again whenever the
// agent's pull requests, their order or its branch list move, which is what
// `pr_revision` counts.
function useBranches(sessionId: string | null, revision: number): BranchesState {
  const [state, setState] = useState<BranchesState>({ data: null, error: null })
  useEffect(() => {
    if (sessionId === null) return
    let live = true
    sessionsApi.pullRequestBranches(sessionId).then(
      (data) => {
        if (live) setState({ data, error: null })
      },
      (e: unknown) => {
        if (live)
          setState((prev) => ({
            data: prev.data,
            error: e instanceof Error ? e.message : "Could not read the branches.",
          }))
      },
    )
    return () => {
      live = false
    }
  }, [sessionId, revision])
  return state
}

function formatFirstSeen(iso: string): string | null {
  const ms = Date.parse(iso)
  if (Number.isNaN(ms)) return null
  return new Date(ms).toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  })
}

function BranchesView({
  prs,
  hidden,
  branches,
}: {
  prs: PrView[]
  hidden: PrView[]
  branches: BranchesState
}) {
  const lookup = (list: PrView[], key: PrKeyView) =>
    list.find((pr) => {
      const own = prKeyOf(pr)
      return own !== null && samePrKey(own, key)
    })
  const find = (key: PrKeyView) => lookup(prs, key)
  // Why a hidden one is hidden, in the words the list uses; null when shown.
  const hiddenWords = (key: PrKeyView) => {
    const pr = lookup(hidden, key)
    if (!pr) return null
    return pr.hidden_reason === "finished" ? "hidden because it is finished" : "hidden"
  }
  if (!branches.data) {
    return branches.error ? (
      <ListLine>
        <ErrorLine>{branches.error}</ErrorLine>
      </ListLine>
    ) : (
      <ListLine muted>Reading the branches…</ListLine>
    )
  }
  // The server's order: the branch checked out now first, then newest first.
  const { branches: rows, on_no_listed_branch: loose } = branches.data
  // A pull request apart whose head is a listed branch is apart because it
  // lives in another repository, not because the branch is missing.
  const listed = new Set(rows.flatMap((branch) => [branch.name, ...branch.former_names]))
  return (
    <div data-testid="branches-list" className={LIST}>
      <ErrorLine size="xs">{branches.error}</ErrorLine>
      <ScrollListRows gap="normal" semantics="list">
        {rows.map((branch) => {
          const seen = branch.first_seen_at ? formatFirstSeen(branch.first_seen_at) : null
          return (
            <li key={branch.name} className="flex items-center gap-3 rounded-lg px-1 py-1.5">
              <GitBranch className="size-4 shrink-0 text-muted-foreground" />
              <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                <span className="flex min-w-0 items-center gap-2">
                  <span data-slot="branch-name" className="truncate font-medium">
                    {branch.name}
                  </span>
                  {branch.current ? (
                    <Badge variant="muted" size="sm">
                      Current
                    </Badge>
                  ) : null}
                </span>
                <span className="flex flex-wrap items-center gap-x-1.5 text-xs text-muted-foreground">
                  {seen ? <span>first seen {seen}</span> : null}
                  {branch.former_names.length > 0 ? (
                    <span>
                      was{" "}
                      {branch.former_names.map((former, i) => (
                        <span key={former}>
                          {i > 0 ? ", " : null}
                          <InlineCode>{former}</InlineCode>
                        </span>
                      ))}
                    </span>
                  ) : null}
                </span>
              </span>
              {/* The chips are 40px square at least under a finger, with
                  gap-2 between neighbours on either axis. */}
              <span className="flex shrink-0 flex-wrap items-center justify-end gap-2 text-sm">
                {branch.prs.length === 0 ? (
                  <span className="text-muted-foreground">No pull request</span>
                ) : (
                  branch.prs.map((key) => {
                    const pr = find(key)
                    return (
                      <span key={keyId(key)} className="inline-flex items-center gap-1">
                        <a
                          href={pr?.url}
                          target="_blank"
                          rel="noopener noreferrer"
                          className={cn(
                            "inline-flex items-center justify-end gap-1 rounded pl-1 font-medium hover:underline pointer-coarse:h-10 pointer-coarse:min-w-10",
                            pr ? prIconClass(pr.state) : "text-muted-foreground",
                          )}
                        >
                          <GitPullRequest className="size-3.5" />
                          {pr ? prName(pr) : `#${key.number}`}
                        </a>
                        {hiddenWords(key) ? (
                          <span className="text-muted-foreground">{hiddenWords(key)}</span>
                        ) : null}
                      </span>
                    )
                  })
                )}
              </span>
            </li>
          )
        })}
      </ScrollListRows>
      {loose.map((key) => {
        const shut = hiddenWords(key)
        const pr = find(key) ?? lookup(hidden, key)
        return (
          <p key={keyId(key)} className="mt-1 text-sm text-muted-foreground">
            <InlineCode>{pr ? prName(pr) : `${key.owner_repo}#${key.number}`}</InlineCode>{" "}
            {/* A key the spine does not hold yet says nothing about how the
                agent got it, so the sentence claims nothing. */}
            {!pr ? (
              "belongs to no branch here."
            ) : pr.attached ? (
              "was attached by you, so it belongs to no branch here."
            ) : pr.head_branch && listed.has(pr.head_branch) ? (
              <>
                was found on <InlineCode>{pr.head_branch}</InlineCode> in another repository, so it
                belongs to no branch here.
              </>
            ) : pr.head_branch ? (
              <>
                was found on <InlineCode>{pr.head_branch}</InlineCode>, a branch not listed here.
              </>
            ) : (
              "was found on a branch dux has not learned yet."
            )}
            {shut === null ? null : shut === "hidden" ? " Hidden." : " Hidden because it is finished."}
          </p>
        )
      })}
    </div>
  )
}
