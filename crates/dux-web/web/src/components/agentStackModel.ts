import { dormantTabNeedsCard, slotTabIdOf, tabProseLabel } from "@/lib/agentTabs"
import { closingTabOf, closingTabsOf, dockClosingTerminals } from "@/lib/closing"
import {
  partsOnScreen,
  resolveStackOpening,
  shouldShowStackStrips,
  stackTypingTarget,
  type AgentTabState,
  type ComputerLayout,
  type PhoneView,
  type StackParts,
} from "@/lib/layoutModel"
import { reorderById } from "@/lib/reorder"
import type { StackMemory } from "@/lib/stackMemory"
import type { DuxState } from "@/lib/store"
import { terminalsForOwner } from "@/lib/terminals"
import type {
  AgentTabView,
  ClosingTerminalView,
  SessionView,
  TerminalView,
} from "@/lib/types"

import type { SelectedTarget } from "./terminalAreaModel"

export interface AgentStackModel {
  sessionId: string
  /** The provider tab on top. */
  tabId: string
  tab: AgentTabView | undefined
  /** The tab on top when it is one a person closed elsewhere whose program has
   * not exited yet: the agent's part shows its card and opens no socket. */
  closingTab: { id: string; label: string } | undefined
  slotTabId: string
  /** The agent's own terminals, in dock order. */
  dock: TerminalView[]
  /** The agent's terminals a person closed whose shell has not exited yet. */
  dockClosing: ClosingTerminalView[]
  /** The dock terminal on screen when it is one of `dockClosing`: the dock's
   * part shows its card where its screen was and opens no socket. */
  closingTerminal: { id: string; label: string } | undefined
  /** The open dock terminal on screen, or null. */
  activeTerminal: string | null
  /** A terminal selected the moment its create answered, before the workspace
   * lists it, or null. */
  unlistedTerminal: string | null
  layout: ComputerLayout
  /** The single part shown and typed into on a phone. */
  view: PhoneView
  /** The layout to record as this opening's, while none is recorded yet. */
  openingToSettle: ComputerLayout | null
  agentTab: AgentTabState
  parts: StackParts
  /** The pty the store names as the one typing goes to. */
  chosenPtyId: string
  /** The pty typing goes to: the chosen one while it is a part on screen, else
   * a part that is, or null with no part at all. */
  typingPtyId: string | null
  /** What the agent's slot shows when it has no live part: the closing card of
   * a closing tab, the short card of a stopped agent beside its dock, the full
   * card otherwise. */
  agentCard: "closing" | "short" | "full" | null
  /** Both strips show, or neither. */
  stripsShown: boolean
  /** Whether the agent's strip shows with no terminals; used for non-driving
   * devices, which do not see the agent's terminals. */
  agentStripShown: boolean
  /** The agent is stopped while its terminals run, so its strip gives way to a
   * band saying so. */
  agentStopped: boolean
}

export function agentStackModel(ctx: {
  target: SelectedTarget
  session: SessionView
  terminals: readonly TerminalView[]
  /** The workspace's closing terminals; none when absent. */
  closingTerminals?: readonly ClosingTerminalView[]
  stackLayouts: DuxState["stackLayouts"]
  stackTerminals: DuxState["stackTerminals"]
  stackTabs: DuxState["stackTabs"]
  memory: StackMemory
  startedDormantTabs: DuxState["startedDormantTabs"]
  pendingSlotTab: DuxState["pendingSlotTab"]
  endedInViewTab: DuxState["endedInViewTab"]
  pendingTerminalOrder: DuxState["pendingTerminalOrder"]
  alwaysShowTabStrip: boolean
  /** Theater shows the part typing goes to alone, maximized. */
  theater: boolean
  /** A phone shows one part at a time and never lays the two out together. */
  surface?: "computer" | "phone"
}): AgentStackModel {
  const phone = ctx.surface === "phone"
  const { target, session } = ctx
  const sessionId = session.id
  const own = terminalsForOwner(ctx.terminals, { kind: "session", sessionId })
    .sort((a, b) => a.sort_order - b.sort_order)
  // A drag just made shows at once; the server's order replaces it.
  const ordered = ctx.pendingTerminalOrder ? reorderById(own, ctx.pendingTerminalOrder) : own
  const dockClosing = dockClosingTerminals(ctx.closingTerminals ?? [], sessionId)
  const addressed =
    target.kind === "terminal" &&
    target.owner.kind === "session" &&
    target.owner.sessionId === sessionId &&
    !ordered.some((t) => t.id === target.terminalId)
      ? target.terminalId
      : null
  const closingShown = dockClosing.find((t) => t.id === addressed)
  const closingTerminal =
    closingShown === undefined ? undefined : { id: closingShown.id, label: closingShown.label }
  // Synthesize a newly created terminal until the next workspace broadcast
  // lists it, so it shows and accepts typing immediately.
  const unlisted = closingShown === undefined ? addressed : null
  const dock = unlisted === null ? ordered : [...ordered, unlistedTerminal(unlisted, sessionId)]
  const dockIds = dock.map((t) => t.id)

  const slotTabId = slotTabIdOf(sessionId, session, ctx.pendingSlotTab) ?? session.slot_tab_id
  // Keep this device's last-shown tab on top while typing in the dock; the
  // server's shared `last_focused_tab` can belong to another device.
  const shownHere = ctx.stackTabs[sessionId] ?? ctx.memory.tab ?? undefined
  const tabId =
    target.kind === "agent"
      ? target.tabId
      : shownHere !== undefined && session.tabs.some((t) => t.id === shownHere)
        ? shownHere
        : slotTabId
  const tab = session.tabs.find((t) => t.id === tabId)
  const closing = target.kind === "agent" ? closingTabOf(session, tabId) : undefined
  const closingTab =
    closing === undefined
      ? undefined
      : {
          id: closing.id,
          label: tabProseLabel(session.tabs, closing.id, closingTabsOf(session)) ?? closing.provider,
        }
  const terminalRunning = dock.length > 0
  const agentStopped = terminalRunning && session.status !== "active"

  const live =
    tab?.has_live_process === true || (tab !== undefined && ctx.startedDormantTabs.includes(tab.id))
  const card = dormantTabNeedsCard(
    { kind: "agent", sessionId, tabId },
    session,
    tab,
    ctx.startedDormantTabs,
    slotTabId,
    ctx.endedInViewTab,
    terminalRunning,
  )
  // A closing tab shows a card: opening its socket would start it again.
  const agentTab: AgentTabState =
    live ? "live" : card || closingTab !== undefined ? "dormant" : "startsOnSight"

  const opening = resolveStackOpening({
    addressTerminal: target.kind === "terminal" ? target.terminalId : null,
    rememberedTerminal: ctx.stackTerminals[sessionId] ?? ctx.memory.terminal,
    rememberedLayout: ctx.memory.layout,
    dockTerminals: dockIds,
    agentStopped,
    anyTerminalRunning: terminalRunning,
  })
  const recorded = ctx.stackLayouts[sessionId]
  // With no dock there is nothing to lay out, and whatever was recorded waits
  // for the next terminal; a closing terminal on screen keeps the dock's part
  // out for its card.
  const laidOut: ComputerLayout =
    closingTerminal !== undefined
      ? unfolded(recorded ?? opening.layout)
      : terminalRunning
        ? (recorded ?? opening.layout)
        : "agent"
  const activeTerminal =
    closingTerminal !== undefined
      ? null
      : target.kind === "terminal" && dockIds.includes(target.terminalId)
        ? target.terminalId
        : opening.activeTerminal
  // Theater maximizes the part typing goes to without touching the layout the
  // stack is in, so leaving it puts that layout back.
  const typingInDock = target.kind === "terminal" && activeTerminal !== null
  const dockInFront = typingInDock || closingTerminal !== undefined
  const layout: ComputerLayout = !ctx.theater
    ? laidOut
    : dockInFront
      ? "terminal"
      : "agent"

  const view: PhoneView = dockInFront ? "terminals" : "agent"
  const parts = partsOnScreen(
    phone ? { surface: "phone", view, agentTab } : { surface: "computer", layout, agentTab },
  )
  const stackParts = [
    ...(parts.agentLiveSocket ? [{ id: tabId, onScreen: parts.agent }] : []),
    ...(activeTerminal !== null ? [{ id: activeTerminal, onScreen: parts.dock }] : []),
  ]
  const chosenPtyId = typingInDock ? activeTerminal : tabId
  const drawnTabs = [...session.tabs, ...closingTabsOf(session)]
  return {
    sessionId,
    tabId,
    tab,
    closingTab,
    slotTabId,
    dock,
    dockClosing,
    closingTerminal,
    activeTerminal,
    unlistedTerminal: unlisted,
    layout,
    view,
    openingToSettle:
      !phone && terminalRunning && recorded === undefined ? opening.layout : null,
    agentTab,
    parts,
    chosenPtyId,
    typingPtyId: stackTypingTarget(stackParts, chosenPtyId),
    // The short card is for an agent sharing the screen with its terminals,
    // which a phone never does.
    agentCard: parts.agentLiveSocket
      ? null
      : closingTab !== undefined
        ? "closing"
        : !phone && agentStopped && tabId === slotTabId
          ? "short"
          : "full",
    // A closing tab or terminal is drawn in its strip, so a closing terminal
    // shows the strips even where the dock has no other.
    stripsShown:
      shouldShowStackStrips(
        drawnTabs,
        dock.length + dockClosing.length,
        ctx.alwaysShowTabStrip,
      ) || dockClosing.length > 0,
    agentStripShown: shouldShowStackStrips(drawnTabs, 0, ctx.alwaysShowTabStrip),
    agentStopped,
  }
}

/** `layout` with the dock's part on screen. */
function unfolded(layout: ComputerLayout): ComputerLayout {
  return layout === "agent" ? "terminal" : layout
}

function unlistedTerminal(id: string, sessionId: string): TerminalView {
  return {
    id,
    owner: { kind: "session", session_id: sessionId },
    label: "Terminal",
    has_output: false,
    working: false,
    typing: false,
    foreground_cmd: null,
    sort_order: Number.MAX_SAFE_INTEGER,
    created_at: "",
    updated_at: "",
    list_after: null,
  }
}
