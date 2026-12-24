import { chip, type Prose } from "./prose"
import type { Spine } from "./workspaceApi"
import { reorderById } from "./reorder"
import { closingTabsOf, drawnAgentTabs } from "./closing"
import type { AgentTabView, ClosingTabView, SessionView } from "./types"
import type { SelectedTarget } from "./store"
import { workspaceProjectId } from "@/lib/agentWorkspace"

/** Whether `tabId` is the session's first (slot) tab via `slot_tab_id`, never comparing to `session.id`. */
export function isFirstTab(session: SessionView, tabId: string): boolean {
  return tabId === session.slot_tab_id
}

export function tabLimitHint(cap: number): string {
  return `Tab limit reached (${cap})`
}

export const ADDING_TAB_HINT = "Adding…"

// Mirrors dux_core::agent_tabs::ONLY_TAB_CLOSE_REFUSAL.
export const ONLY_TAB_CLOSE_REFUSAL =
  "This is the agent's only tab, so closing it would leave the agent with no tab at all. Detach the agent instead to stop everything it is running, or add another tab first."

/** Slot-tab check for id-only layers (use `isFirstTab` when holding a `SessionView`).
 *  Pass `slotTabId` once known; without it, only the `sessionId` placeholder matches. */
export function isSlotTabTarget(
  sessionId: string,
  tabId: string,
  slotTabId?: string,
): boolean {
  return tabId === (slotTabId ?? slotTabTargetId(sessionId))
}

/** Placeholder tab id used by id-only layers to mean "this agent's slot tab" before the spine resolves it. */
export function slotTabTargetId(sessionId: string): string {
  return sessionId
}

/** Client-side drag order overlay; once `answered` is set, retired by the first fetch
 *  started after `seq` or push reaching `minRev` (null means pushes cannot retire it). */
export interface PendingTabOrder {
  ids: string[]
  answered: { seq: number; minRev: number | null } | null
}

/** Applies pending drag-order and slot-promotion overlays so callers see the displayed strip. */
export function sessionAsShown(
  session: SessionView,
  pendingOrder: PendingTabOrder | undefined,
  pendingSlot: PendingSlotTab | undefined,
): SessionView {
  const tabs = pendingOrder ? reorderById(session.tabs, pendingOrder.ids) : session.tabs
  const slot = pendingSlot?.promotedTabId ?? session.slot_tab_id
  if (tabs === session.tabs && slot === session.slot_tab_id) return session
  return { ...session, tabs, slot_tab_id: slot }
}

/** Optimistic slot promotion after closing the slot tab; retired once the spine drops
 *  `closedTabId` (keying on `promotedTabId` would linger across a second promotion). */
export interface PendingSlotTab {
  closedTabId: string
  promotedTabId: string
}

/** Live slot tab id for `sessionId`, preferring a pending local promotion over the spine. */
export function slotTabIdOf(
  sessionId: string,
  session: SessionView | undefined,
  pending: Record<string, PendingSlotTab>,
): string | undefined {
  return pending[sessionId]?.promotedTabId ?? session?.slot_tab_id
}

/** Whether a dormant tab shows the "Start session" card instead of mounting the PTY
 *  pane (which auto-starts it). Pass `slotTabIdOf(...)` so a just-promoted tab is not misclassified. */
export function dormantTabNeedsCard(
  target: SelectedTarget | null,
  session: SessionView | undefined,
  focusedTab: AgentTabView | undefined,
  startedDormantTabs: string[],
  slotTabId?: string,
  endedInViewTabId?: string | null,
  terminalRunning = false,
): boolean {
  if (!target || target.kind !== "agent") return false
  if (!focusedTab || focusedTab.has_live_process) return false
  if (startedDormantTabs.includes(focusedTab.id)) return false
  if (focusedTab.id === endedInViewTabId) return true
  const slot = slotTabId ?? session?.slot_tab_id
  if (!session || focusedTab.id !== slot) return true
  return focusedTab.last_run_failed === true || terminalRunning
}

/** Whether a live slot tab stopped cleanly while viewed (failed runs use the dormant
 *  diagnosis card; extra tabs close on clean exit). Gated on `everReady` to ignore unopened panes. */
export function slotTabEndedInView(
  isSessionSlotTab: boolean,
  everReady: boolean,
  sessionStatus: string | undefined,
  lastRunFailed: boolean,
): boolean {
  if (!isSessionSlotTab || !everReady) return false
  if (!sessionStatus || sessionStatus === "active") return false
  return !lastRunFailed
}

/** Whether a tab's PTY socket should stop reconnecting because the spine removed it.
 *  Returns false for an unloaded/empty tab list or the `sessionId` slot placeholder. */
export function agentTabSocketGone(
  tabs: AgentTabView[] | undefined,
  sessionId: string,
  tabId: string,
): boolean {
  if (tabs === undefined || tabs.length === 0) return false
  if (isSlotTabTarget(sessionId, tabId)) return false
  return !tabs.some((t) => t.id === tabId)
}

export function shouldShowTabStrip(
  tabs: readonly { id: string }[],
  alwaysShow = false,
): boolean {
  return alwaysShow || tabs.length >= 2
}

/** The names of an agent's open tabs and of its closing tabs: each provider is
 *  numbered over both by creation, ties broken by place in the strip as drawn,
 *  so dragging renames nothing and an open tab keeps its number while another is
 *  closing; mirrors `dux_core::agent_tabs::tab_labels` over `Engine::tab_strip_labels`.
 *  A closing tab reads the label the server numbered it with. Every place that
 *  names a tab goes through it. */
export function agentTabNames(
  open: readonly Pick<AgentTabView, "provider" | "created_at_ms">[],
  closing: readonly Pick<ClosingTabView, "provider" | "created_at_ms" | "label" | "open_tabs_before">[] = [],
): { open: string[]; closing: string[] } {
  const strip = drawnAgentTabs(open, closing).map((drawn) => drawn.item)
  const name = new Map(
    strip.map((tab, i) => {
      const created = tab.created_at_ms ?? 0
      const older = strip.filter(
        (other, j) =>
          other.provider === tab.provider &&
          ((other.created_at_ms ?? 0) < created ||
            ((other.created_at_ms ?? 0) === created && j < i)),
      ).length
      return [tab, older === 0 ? tab.provider : `${tab.provider} ${older + 1}`] as const
    }),
  )
  return {
    open: open.map((tab) => name.get(tab)!),
    closing: closing.map((tab) => tab.label),
  }
}

/** The names of an agent's open tabs (`agentTabNames`). */
export function tabLabels(
  tabs: readonly AgentTabView[],
  closing: readonly ClosingTabView[] = [],
): string[] {
  return agentTabNames(tabs, closing).open
}

/** Capitalized name of `tabId`, open or closing (or `undefined` if absent), from
 *  `agentTabNames`; mirrors `dux_core::agent_tabs::prose_tab_label` / `Engine::tab_prose_label`. */
export function tabProseLabel(
  tabs: readonly AgentTabView[],
  tabId: string,
  closing: readonly ClosingTabView[] = [],
): string | undefined {
  const names = agentTabNames(tabs, closing)
  const open = tabs.findIndex((t) => t.id === tabId)
  const shut = closing.findIndex((t) => t.id === tabId)
  const label = open >= 0 ? names.open[open] : shut >= 0 ? names.closing[shut] : undefined
  if (label === undefined) return undefined
  return label.charAt(0).toUpperCase() + label.slice(1)
}

export interface CloseTabConsequences {
  sessionLabel: Prose
  willDetach: boolean
  successorLabel: string | undefined
}

export function closeTabConsequences(
  session: SessionView | undefined,
  tab: AgentTabView | undefined,
): CloseTabConsequences {
  const provider = tab?.provider
  return {
    sessionLabel: provider ? ["the ", chip(provider), " session"] : ["the session"],
    willDetach: closeDetachesAgent(session, tab),
    successorLabel: slotSuccessorLabel(session, tab),
  }
}

/** True when closing `tab` leaves no other live tab (dormant siblings do not count). */
export function closeDetachesAgent(
  session: SessionView | undefined,
  tab: AgentTabView | undefined,
): boolean {
  const liveTabs = session?.tabs.filter((t) => t.has_live_process).length ?? 0
  return (tab?.has_live_process ?? false) ? liveTabs <= 1 : liveTabs === 0
}

/** Next tab to focus after closing `closedTabId` (right neighbor, else left); pass pre-close `tabs`. */
export function tabAfterClose(
  tabs: readonly AgentTabView[],
  closedTabId: string,
): string | undefined {
  const index = tabs.findIndex((t) => t.id === closedTabId)
  if (index === -1) return undefined
  return (tabs[index + 1] ?? tabs[index - 1])?.id
}

/** Prose label of the tab promoted to the session slot when closing the slot tab,
 *  or `undefined` otherwise (relies on `session.tabs` arriving in strip order). */
export function slotSuccessorLabel(
  session: SessionView | undefined,
  tab: AgentTabView | undefined,
): string | undefined {
  if (!session || !tab || !isFirstTab(session, tab.id)) return undefined
  const successor = session.tabs.find((t) => t.id !== tab.id)
  return successor ? tabProseLabel(session.tabs, successor.id, closingTabsOf(session)) : undefined
}

/** Default tab to focus when opening a session (deep links override in `store.ts`);
 *  mirrors `AgentSession::resolved_focused_tab`. */
export function resolveFocusedTab(session: SessionView): string {
  const remembered = session.last_focused_tab
  if (
    remembered &&
    !isFirstTab(session, remembered) &&
    session.tabs.some((t) => t.id === remembered)
  ) {
    return remembered
  }
  return session.slot_tab_id
}

/** True when a stale `PUT .../focused-tab` response settled with a different tab
 *  than the latest intent, requiring a corrective re-PUT. */
export function shouldRefireFocusPut(
  latest: { generation: number; tabId: string | null },
  settled: { generation: number; tabId: string | null },
): boolean {
  return latest.generation !== settled.generation && latest.tabId !== settled.tabId
}

/** Effective provider for a new tab on `session` (falls back to `session.provider` if
 *  the project is missing from the spine); mirrors `Engine::default_provider_for_new_tab`. */
export function defaultProviderForSession(
  spine: Spine | null,
  session: SessionView,
): string {
  const project = spine?.projects.find(
    (p) => p.id === workspaceProjectId(session.workspace),
  )
  return project?.default_provider ?? session.provider
}
