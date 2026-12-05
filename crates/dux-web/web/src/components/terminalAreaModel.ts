import { dormantTabNeedsCard, slotTabIdOf } from "@/lib/agentTabs"
import { sessionPrs } from "@/lib/pr"
import type { DuxState } from "@/lib/store"
import { ownerSessionId as terminalOwnerSessionId } from "@/lib/terminalOwner"
import type { Bootstrap } from "@/lib/bootstrapApi"
import type { AgentTabView, PrView, SessionView } from "@/lib/types"

export type SelectedTarget = NonNullable<DuxState["selectedTarget"]>

export type TerminalAreaModel = {
  prs: PrView[]
  bannerAtBottom: boolean
  targetId: string
  paneKey: string
  session: SessionView | undefined
  tabs: AgentTabView[]
  focusedTab: AgentTabView | undefined
  dormant: boolean
}

/** Key used by per-pane registries: focused tab id for agents, terminal id for terminals. */
export function targetPtyId(target: SelectedTarget): string {
  return target.kind === "agent" ? target.tabId : target.terminalId
}

type DormantContext = {
  spine: DuxState["spine"]
  startedDormantTabs: DuxState["startedDormantTabs"]
  pendingSlotTab: DuxState["pendingSlotTab"]
  endedInViewTab: DuxState["endedInViewTab"]
}

/** Whether the target shows the Start session card instead of a mounted pane. */
export function targetTabDormant(target: SelectedTarget, ctx: DormantContext): boolean {
  return terminalAreaModel({
    ...ctx,
    target,
    bootstrap: null,
    selectedSessionId: null,
    terminalEpoch: 0,
  }).dormant
}

export function terminalAreaModel(ctx: {
  target: SelectedTarget
  spine: DuxState["spine"]
  bootstrap: Bootstrap | null
  selectedSessionId: string | null
  terminalEpoch: number
  startedDormantTabs: DuxState["startedDormantTabs"]
  pendingSlotTab: DuxState["pendingSlotTab"]
  endedInViewTab: DuxState["endedInViewTab"]
}): TerminalAreaModel {
  const { target, spine } = ctx
  // Reconnects bump terminalEpoch to remount an already-focused agent pane; terminals do not reconnect.
  const isAgent = target.kind === "agent"
  const targetId = targetPtyId(target)
  const ownerSessionId = isAgent
    ? target.sessionId
    : terminalOwnerSessionId(target.owner)
  const session = spine?.sessions.find((s) => s.id === ownerSessionId)
  const tabs = session?.tabs ?? []
  const focusedTab = isAgent
    ? tabs.find((t) => t.id === target.tabId)
    : undefined
  const slotTabId = slotTabIdOf(ownerSessionId ?? "", session, ctx.pendingSlotTab)
  const prSession = spine?.sessions.find((s) => s.id === ctx.selectedSessionId)
  return {
    prs: prSession ? sessionPrs(prSession) : [],
    bannerAtBottom: ctx.bootstrap?.pr_banner_position === "bottom",
    targetId,
    paneKey: isAgent ? `${targetId}:${ctx.terminalEpoch}` : targetId,
    session,
    tabs,
    focusedTab,
    dormant: dormantTabNeedsCard(
      target,
      session,
      focusedTab,
      ctx.startedDormantTabs,
      slotTabId,
      ctx.endedInViewTab,
    ),
  }
}
