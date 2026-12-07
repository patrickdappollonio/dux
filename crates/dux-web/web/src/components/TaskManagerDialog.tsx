import {
  Activity,
  ChevronDown,
  ChevronRight,
  Circle,
  CircleStop,
  SquareTerminal,
  TriangleAlert,
  type LucideIcon,
} from "lucide-react"
import { useCallback, useEffect, useMemo, useRef, useState } from "react"

import { AttachedSection } from "@/components/AttachedSection"
import { ExplainedWhenDisabled } from "@/components/ExplainedWhenDisabled"
import { guardedConfirmAction } from "@/components/guardedConfirmAction"
import { Modal, useModalLifetime } from "@/components/modal"
import { ProviderIcon } from "@/components/ProviderIcon"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { Badge } from "@/components/ui/badge"
import { ActionButton } from "@/components/ui/action-button"
import { EmptyState } from "@/components/ui/empty"
import { usePartChangeReason } from "@/hooks/use-agent-active-elsewhere"
import { useAttachedOverride } from "@/hooks/use-attached-override"
import { useIsMobile, useIsNarrowComputerLayout } from "@/hooks/use-mobile"
import { useIsTruncated } from "@/hooks/use-truncated"
import { FOCUS_RING } from "@/lib/focusRing"
import { formatRegularCount } from "@/lib/formatRegularCount"
import { formatBytes, formatCpu } from "@/lib/formatStats"
import {
  RESOURCE_POLL_INTERVAL_MS,
  nextPollDelay,
  pollIntervalLabel,
  shouldPoll,
  statsAreStale,
} from "@/lib/resourcePoll"
import {
  nothingRunning,
  taskManagerRows,
  taskManagerSummary,
  type TaskRow,
  type TaskRowKind,
} from "@/lib/resourceRows"
import {
  ResourcesFetchError,
  resourcesApi,
  type ResourceStatsView,
} from "@/lib/resourcesApi"
import { errorNotice } from "@/lib/jsonRequest"
import type { Notice } from "@/lib/notify"
import {
  providerMarkForSession,
  providerMarkForTab,
  type ProviderMark,
} from "@/lib/providerMark"
import { useRowWatch } from "@/lib/paneCover"
import { renderProse } from "@/lib/prose"
import {
  closeStopAll,
  leftRunningProse,
  type StopAllRefusal,
  stopAllNothingReason,
  stopAllPlan,
  closeTaskManager,
  openCloseTab,
  openDeleteTerminal,
  openForceStopAgent,
  openStopAll,
  stopAllRunning,
  useDux,
} from "@/lib/store"
import { cn } from "@/lib/utils"

// Process monitor showing one row per live provider tab or terminal, updated
// by REST poll while open; every stop action opens a confirmation dialog.
export function TaskManagerDialog() {
  const { taskManagerOpen, stopAllOpen } = useDux()
  const life = useModalLifetime(taskManagerOpen)
  return (
    <>
      {/* Unmounting after close resets sample/expansion state and tears down the
          poll loop without manual reset logic. */}
      {life.mounted ? (
        <TaskManager key={life.epoch} open={taskManagerOpen} onClosed={life.onClosed} />
      ) : null}
      <ConfirmStopAllDialog open={stopAllOpen} />
    </>
  )
}

function TaskManager({ open, onClosed }: { open: boolean; onClosed: () => void }) {
  const state = useDux()
  const { spine } = state
  // Branch in JS rather than CSS-hiding both layouts to avoid duplicate Stop
  // controls in the DOM; narrow desktop windows stack like phones.
  const phone = useIsMobile()
  const isMobile = useIsNarrowComputerLayout() || phone
  const [stats, setStats] = useState<ResourceStatsView[]>([])
  const [expanded, setExpanded] = useState<Set<string>>(new Set())
  const [lastSuccessAt, setLastSuccessAt] = useState<number | null>(null)
  const [pollError, setPollError] = useState<Notice | null>(null)
  // Stored as state rather than read at render time so a failing poll triggers a re-render.
  const [now, setNow] = useState<number | null>(null)

  const sessions = useMemo(() => spine?.sessions ?? [], [spine])
  const projects = useMemo(() => spine?.projects ?? [], [spine])
  const terminals = useMemo(() => spine?.terminals ?? [], [spine])
  const sessionsById = useMemo(
    () => new Map(sessions.map((session) => [session.id, session] as const)),
    [sessions],
  )
  const rows = useMemo(
    () => taskManagerRows(sessions, stats, projects, terminals),
    [sessions, stats, projects, terminals],
  )
  function agentMark(row: TaskRow): ProviderMark | null {
    if (row.sessionId === null) return null
    const session = sessionsById.get(row.sessionId)
    if (session === undefined) return null
    const extraTab = row.nested
      ? (session.tabs ?? []).find((tab) => tab.id === row.targetId)
      : undefined
    if (extraTab !== undefined) {
      return providerMarkForTab(state.bootstrap?.provider_drop_paste, extraTab)
    }
    return providerMarkForSession(
      state.bootstrap?.provider_drop_paste,
      session,
      state.pendingSlotTab,
    )
  }
  const empty = nothingRunning(rows)
  const stale = now !== null && statsAreStale(now, lastSuccessAt)
  const summary = useMemo(() => taskManagerSummary(rows), [rows])
  const changeReason = usePartChangeReason()
  const nothingToStop = stopAllNothingReason(stopAllPlan(state))
  function stopBlocked(row: TaskRow): string | null {
    if (!row.stoppable || row.targetId === null) return null
    return row.sessionId !== null
      ? changeReason({ sessionId: row.sessionId })
      : changeReason({ terminalId: row.targetId })
  }

  useEffect(() => {
    let cancelled = false
    let timer: ReturnType<typeof setTimeout> | undefined
    const controller = new AbortController()

    async function tick() {
      if (cancelled) return
      if (!shouldPoll({ open: true, hidden: document.hidden })) {
        // Hidden: idle until `visibilitychange` restarts the loop.
        return
      }
      const startedAt = Date.now()
      try {
        const resp = await resourcesApi.get(controller.signal)
        if (!cancelled) {
          setStats(resp.rows)
          setLastSuccessAt(Date.now())
          setPollError(null)
        }
      } catch (e) {
        // Structured server refusals surface right away so stale or empty stats
        // never read as live; plain transport drops stay on the staleness timer.
        if (
          !cancelled &&
          e instanceof ResourcesFetchError &&
          (e.reason === "not-sent" ||
            e.reason === "no-answer" ||
            e.reason === "unavailable" ||
            e.kind === "failed")
        ) {
          setPollError(errorNotice(e, "dux could not read the live resource stats."))
        }
      }
      if (!cancelled) setNow(Date.now())
      if (cancelled) return
      timer = setTimeout(
        tick,
        nextPollDelay(RESOURCE_POLL_INTERVAL_MS, Date.now() - startedAt),
      )
    }

    function onVisibility() {
      if (document.hidden) {
        if (timer !== undefined) clearTimeout(timer)
        return
      }
      if (timer !== undefined) clearTimeout(timer)
      void tick()
    }

    document.addEventListener("visibilitychange", onVisibility)
    void tick()

    return () => {
      cancelled = true
      if (timer !== undefined) clearTimeout(timer)
      controller.abort()
      document.removeEventListener("visibilitychange", onVisibility)
    }
  }, [])

  // Auto-close only after being populated so opening an empty dialog does not flash shut.
  const wasPopulated = useRef(false)
  useEffect(() => {
    if (!empty) {
      wasPopulated.current = true
      return
    }
    if (wasPopulated.current) closeTaskManager()
  }, [empty])

  const toggleExpanded = useCallback((key: string) => {
    setExpanded((prev) => {
      const next = new Set(prev)
      if (next.has(key)) next.delete(key)
      else next.add(key)
      return next
    })
  }, [])

  function handleStop(row: TaskRow) {
    if (row.targetId === null) return
    // Handle terminals before checking for a session: project/standalone terminals have none.
    if (row.kind === "terminal") {
      openDeleteTerminal(row.targetId)
      return
    }
    if (row.sessionId === null) return
    // Top-level agent rows force-stop the agent; nested rows close that extra tab.
    if (!row.nested) {
      openForceStopAgent(row.sessionId)
      return
    }
    openCloseTab(row.sessionId, row.targetId)
  }

  return (
    <Modal
      kind="report"
      open={open}
      onClose={closeTaskManager}
      onClosed={onClosed}
      size="w704"
      title="Task Manager"
      description="What's running, what it costs, and how to stop it. Agents detach and can be reconnected; terminals are destroyed."
      toolbar={
        pollError !== null ? (
          <p className="flex items-center gap-1.5 text-xs text-muted-foreground">
            <TriangleAlert className="size-3.5 shrink-0" aria-hidden />
            <span>
              {typeof pollError === "string" ? pollError : renderProse(pollError)}
              {lastSuccessAt !== null
                ? " Showing the last sample, not live numbers."
                : ""}
            </span>
          </p>
        ) : stale ? (
          <p className="flex items-center gap-1.5 text-xs text-muted-foreground">
            <TriangleAlert className="size-3.5 shrink-0" aria-hidden />
            Stats stalled: showing the last successful sample, not live numbers.
          </p>
        ) : (
          <LivePollPill intervalMs={RESOURCE_POLL_INTERVAL_MS} />
        )
      }
      closeLabel="Done"
      actions={
        empty
          ? undefined
          : [
              {
                label: "Force stop everything…",
                tone: "destructive",
                onSelect: openStopAll,
                disabledReason: nothingToStop,
              },
            ]
      }
      footerNote={summary ? <span className="tabular-nums">{summary}</span> : undefined}
    >
      {/* Desktop scrolls inside the card with a stable gutter so scrollbars stay
          clear of the Force stop column; phones scroll the modal body instead. */}
      <div
        data-testid="task-manager-scroll"
        className="md:max-h-96 md:overflow-y-auto md:pr-2 md:[scrollbar-gutter:stable]"
      >
        {isMobile ? null : (
          <table className="w-full table-fixed border-collapse text-sm">
            <thead>
              {/* Fixed widths sized for max stat values keep live updates from shifting
                  the Name column's truncation boundary. */}
              <tr className="text-[10px] tracking-wide text-muted-foreground uppercase">
                <th className="py-1 pr-2 text-left font-medium">Name</th>
                <th className="w-[4.5rem] py-1 pr-2 text-right font-medium">PID</th>
                <th className="w-14 py-1 pr-2 text-right font-medium">Procs</th>
                <th className="w-20 py-1 pr-2 text-right font-medium">CPU</th>
                <th className="w-24 py-1 pr-2 text-right font-medium">Memory</th>
                <th className="w-28 py-1" />
              </tr>
            </thead>
            <tbody>
              {rows.map((row) => (
                <DesktopRow
                  key={row.key}
                  row={row}
                  mark={agentMark(row)}
                  expanded={expanded.has(row.key)}
                  onToggle={() => toggleExpanded(row.key)}
                  onStop={() => handleStop(row)}
                  stopBlocked={stopBlocked(row)}
                />
              ))}
            </tbody>
          </table>
        )}

        {isMobile ? (
          <div className="flex flex-col gap-1">
            {rows.map((row) => (
              <MobileRow
                key={row.key}
                row={row}
                mark={agentMark(row)}
                expanded={expanded.has(row.key)}
                onToggle={() => toggleExpanded(row.key)}
                onStop={() => handleStop(row)}
                stopBlocked={stopBlocked(row)}
              />
            ))}
          </div>
        ) : null}

        {empty && pollError === null ? (
          <EmptyState size="compact" title="Nothing is running." />
        ) : null}
      </div>
    </Modal>
  )
}

function LivePollPill({ intervalMs }: { intervalMs: number }) {
  return (
    <span className="flex shrink-0 items-center gap-1.5 text-xs text-muted-foreground">
      <Circle
        aria-hidden
        className="size-2 shrink-0 fill-current agent-status-dot agent-status-dot--on"
      />
      Updating {pollIntervalLabel(intervalMs)}
    </span>
  )
}

const ROW_ICONS: Partial<Record<Exclude<TaskRowKind, "agent">, LucideIcon>> = {
  dux: Activity,
  terminal: SquareTerminal,
}

function RowIcon({
  row,
  mark,
}: {
  row: TaskRow
  mark: ProviderMark | null
}) {
  if (row.kind === "agent") {
    return (
      <ProviderIcon
        mark={mark}
        aria-hidden
        className="size-3.5 shrink-0 text-muted-foreground"
      />
    )
  }
  const Icon = ROW_ICONS[row.kind]
  if (!Icon) return null
  return <Icon aria-hidden className="size-3.5 shrink-0 text-muted-foreground" />
}

function DuxBadge() {
  return (
    <Badge variant="self">this process</Badge>
  )
}

// A dash, not a disabled button: dux and TOTAL have nothing to stop, and a
// disabled control would imply an action that does not exist.
function NoStop() {
  return (
    <span aria-hidden className="text-muted-foreground/50">
      -
    </span>
  )
}

// Defer to core's flag rather than `children.length`: `children` includes the
// row's own root process, so a leaf has length 1.
function rowHasBreakdown(row: TaskRow): boolean {
  return row.stats?.has_breakdown ?? false
}

function ExpandToggle({
  row,
  expanded,
  onToggle,
}: {
  row: TaskRow
  expanded: boolean
  onToggle: () => void
}) {
  if (!rowHasBreakdown(row)) return <span className="inline-block w-4" />
  const Icon = expanded ? ChevronDown : ChevronRight
  return (
    <button
      type="button"
      onClick={onToggle}
      aria-expanded={expanded}
      aria-label={
        expanded
          ? `Hide ${row.name} child processes`
          : `Show ${row.name} child processes`
      }
      // 40px touch target on phones/coarse pointers to prevent misclicks onto Force stop.
      className="inline-flex size-4 max-md:size-10 pointer-coarse:size-10 shrink-0 items-center justify-center rounded text-muted-foreground hover:text-foreground"
    >
      <Icon className="size-3.5" />
    </button>
  )
}

// Omits `pid` because TOTAL renders blank while unsampled rows render "-".
function statCells(stats: ResourceStatsView | null) {
  return {
    cpu: stats ? formatCpu(stats.cpu_percent) : "-",
    mem: stats ? formatBytes(stats.rss_bytes) : "-",
    procs: stats ? String(stats.process_count) : "-",
  }
}

function ShortenedName({ name, className }: { name: string; className?: string }) {
  const { ref, truncated } = useIsTruncated<HTMLSpanElement>(name)
  const [hovered, setHovered] = useState(false)
  const [tapped, setTapped] = useState(false)
  // Clear tap state once untruncated so a later re-truncation does not reopen the tooltip.
  if (tapped && !truncated) setTapped(false)
  return (
    <SimpleTooltip
      content={name}
      open={truncated && (hovered || tapped)}
      onOpenChange={(next) => {
        setHovered(next)
        if (!next) setTapped(false)
      }}
    >
      <span
        ref={ref}
        data-shortened={truncated ? "" : undefined}
        tabIndex={truncated ? 0 : undefined}
        onClick={truncated ? () => setTapped(true) : undefined}
        className={cn("min-w-0 truncate rounded-sm", FOCUS_RING, className)}
      >
        {name}
      </span>
    </SimpleTooltip>
  )
}

function DesktopRow({
  row,
  mark,
  expanded,
  onToggle,
  onStop,
  stopBlocked,
}: {
  row: TaskRow
  mark: ProviderMark | null
  expanded: boolean
  onToggle: () => void
  onStop: () => void
  stopBlocked: string | null
}) {
  const isTotal = row.kind === "total"
  const { cpu, mem, procs } = statCells(row.stats)
  const pid = isTotal ? "" : row.stats?.pid != null ? String(row.stats.pid) : "-"
  // The body is gated on the same rule as the toggle: the expansion set outlives
  // the tree's shape, so a row that loses its children must stop rendering them.
  const children = rowHasBreakdown(row) ? (row.stats?.children ?? []) : []

  return (
    <>
      <tr
        data-testid={`task-row-${row.key}`}
        className={cn(
          "group/task hover:bg-muted/50",
          isTotal && "border-t border-border font-medium",
        )}
      >
        {/* Zero max-width lets this cell shrink below content width so long names truncate. */}
        <td className="w-full max-w-0 py-1.5 pr-2">
          <div
            className={cn("flex min-w-0 items-center gap-1.5", row.nested && "pl-5")}
          >
            {isTotal ? (
              <span className="inline-block w-4" />
            ) : (
              <ExpandToggle row={row} expanded={expanded} onToggle={onToggle} />
            )}
            <RowIcon row={row} mark={mark} />
            <ShortenedName name={row.name} />
            {row.kind === "dux" ? <DuxBadge /> : null}
            {row.detail ? (
              <ShortenedName
                name={row.detail}
                className="max-w-[40%] shrink-0 font-mono text-xs text-muted-foreground"
              />
            ) : null}
          </div>
        </td>
        <td className="py-1.5 pr-2 text-right whitespace-nowrap tabular-nums">{pid}</td>
        <td className="py-1.5 pr-2 text-right whitespace-nowrap tabular-nums">{procs}</td>
        <td className="py-1.5 pr-2 text-right whitespace-nowrap tabular-nums">{cpu}</td>
        <td className="py-1.5 pr-2 text-right whitespace-nowrap tabular-nums">{mem}</td>
        <td className="py-1.5 text-right">
          {row.stoppable ? (
            <ExplainedWhenDisabled disabled={stopBlocked !== null} hint={stopBlocked} className="rounded-lg">
              <ActionButton
                purpose="standard"
                size="sm"
                icon={CircleStop}
                onClick={onStop}
                disabled={stopBlocked !== null}
                aria-label={row.stopLabel}
              >
                Force stop
              </ActionButton>
            </ExplainedWhenDisabled>
          ) : (
            <NoStop />
          )}
        </td>
      </tr>
      {expanded
        ? children.map((child) => (
            <tr
              key={`${row.key}-${child.pid}`}
              data-testid={`child-row-${child.pid}`}
              className="text-xs text-muted-foreground"
            >
              <td className="w-full max-w-0 py-0.5 pr-2">
                <div className={cn("flex min-w-0 items-baseline pl-10", row.nested && "pl-15")}>
                  <ShortenedName name={child.name} className="font-mono" />
                  {/* Breakdown includes the root so rows sum to total; label it to distinguish from the parent row. */}
                  {child.is_root ? (
                    <span className="ml-1.5 shrink-0 whitespace-nowrap text-muted-foreground/70">
                      (this process)
                    </span>
                  ) : null}
                </div>
              </td>
              <td className="py-0.5 pr-2 text-right whitespace-nowrap tabular-nums">
                {child.pid}
              </td>
              {/* A child is one process, so its Procs cell is intentionally empty. */}
              <td className="py-0.5 pr-2 text-right whitespace-nowrap tabular-nums" />
              <td className="py-0.5 pr-2 text-right whitespace-nowrap tabular-nums">
                {formatCpu(child.cpu_percent)}
              </td>
              <td className="py-0.5 pr-2 text-right whitespace-nowrap tabular-nums">
                {formatBytes(child.rss_bytes)}
              </td>
              <td />
            </tr>
          ))
        : null}
    </>
  )
}

function MobileRow({
  row,
  mark,
  expanded,
  onToggle,
  onStop,
  stopBlocked,
}: {
  row: TaskRow
  mark: ProviderMark | null
  expanded: boolean
  onToggle: () => void
  onStop: () => void
  stopBlocked: string | null
}) {
  const isTotal = row.kind === "total"
  const { cpu, mem, procs } = statCells(row.stats)
  // Same body gate as the desktop row: see `DesktopRow`.
  const children = rowHasBreakdown(row) ? (row.stats?.children ?? []) : []

  return (
    <div
      className={cn(
        "rounded-md px-2 py-1.5",
        isTotal && "border-t border-border font-medium",
        row.nested && "ml-4",
      )}
    >
      <div className="flex items-center justify-between gap-3">
        <div className="flex min-w-0 items-center gap-1.5">
          {isTotal ? null : (
            <ExpandToggle row={row} expanded={expanded} onToggle={onToggle} />
          )}
          <RowIcon row={row} mark={mark} />
          <div className="min-w-0">
            <div className="flex min-w-0 items-center gap-1.5 text-sm">
              <ShortenedName name={row.name} />
              {row.kind === "dux" ? <DuxBadge /> : null}
            </div>
            <div className="truncate text-xs text-muted-foreground tabular-nums">
              {cpu} · {mem} · {procs} {row.stats?.process_count === 1 ? "proc" : "procs"}
            </div>
          </div>
        </div>
        {row.stoppable ? (
          <ExplainedWhenDisabled disabled={stopBlocked !== null} hint={stopBlocked} className="rounded-lg">
            <ActionButton
              purpose="standard"
              size="sm"
              icon={CircleStop}
              onClick={onStop}
              disabled={stopBlocked !== null}
              aria-label={row.stopLabel}
            >
              Force stop
            </ActionButton>
          </ExplainedWhenDisabled>
        ) : null}
      </div>
      {expanded ? (
        <ul className="mt-1 flex flex-col gap-0.5 pl-6">
          {children.map((child) => (
            <li
              key={child.pid}
              className="flex items-center justify-between gap-2 text-xs text-muted-foreground"
            >
              <span className="flex min-w-0 items-baseline font-mono">
                <ShortenedName name={child.name} />
                {/* Breakdown includes the root so rows sum to total; label it to distinguish from the parent row. */}
                {child.is_root ? (
                  <span className="ml-1.5 shrink-0 text-muted-foreground/70">
                    (this process)
                  </span>
                ) : null}
              </span>
              <span className="shrink-0 tabular-nums">
                pid {child.pid} · {formatCpu(child.cpu_percent)} ·{" "}
                {formatBytes(child.rss_bytes)}
              </span>
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  )
}

function ConfirmStopAllDialog({ open }: { open: boolean }) {
  const state = useDux()
  // Re-read whenever a pane hears who drives its row.
  useRowWatch(null)
  const plan = stopAllPlan(state)
  const { blockers, pending, cancelRef, confirm } = useAttachedOverride(
    open,
    "stop-all",
  )
  // Subset refused for attached viewers; everything else already stopped, so
  // a forced retry sends only these. Cleared when the dialog closes.
  const [refused, setRefused] = useState<StopAllRefusal | null>(null)
  const [wasOpen, setWasOpen] = useState(open)
  if (wasOpen !== open) {
    setWasOpen(open)
    if (!open) setRefused(null)
  }
  const agents = (refused?.agents ?? plan.agents).length
  const terminals = (refused?.terminals ?? plan.terminals).length
  const nothingToStop = refused === null ? stopAllNothingReason(plan) : null

  async function handleConfirm() {
    const done = await confirm(async (accepted) => {
      const answer = await stopAllRunning(refused, accepted)
      if (answer !== null) setRefused(answer)
      return answer?.blockers ?? null
    })
    if (done) closeStopAll()
  }

  return (
    <Modal
      kind="confirm"
      open={open}
      onClose={closeStopAll}
      title="Force stop everything?"
      description={
        <>
          {`This stops ${formatRegularCount(agents, "agent")} and ${formatRegularCount(terminals, "terminal")} immediately, with no shutdown wait. `}
          Agents detach and stay in Projects, reopenable; terminals are
          destroyed and cannot be recovered.
        </>
      }
      cancelLabel="Cancel"
      safeRef={cancelRef}
      confirm={guardedConfirmAction({
        verb: "Force stop everything",
        blockers,
        pending,
        onConfirm: () => void handleConfirm(),
        drivenHint: nothingToStop,
      })}
    >
      {/* One child, null when there is nothing to add: a body of empty parts
          would still be drawn, as a gap under the question. */}
      {plan.left.length > 0 || blockers?.length ? (
        <>
          {plan.left.length > 0 ? (
            <p className="text-sm text-muted-foreground">
              {renderProse(leftRunningProse(plan.left))}
            </p>
          ) : null}
          <AttachedSection blockers={blockers} />
        </>
      ) : null}
    </Modal>
  )
}
