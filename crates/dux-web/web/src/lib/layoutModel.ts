// Stateless layout rules for an agent pane and its companion-terminal dock on computer and phone.

import { agentRowVisual } from "./agentRow"
import { shouldShowTabStrip } from "./agentTabs"
import { terminalStateWord } from "./flatTerminals"
import type { SessionView, TerminalView } from "./types"

export type ComputerLayout = "agent" | "split" | "terminal"

export type PhoneView = "agent" | "terminals"

export type StackPart = "agent" | "dock"

export type LayoutAction = "hideTerminals" | "maximizeTerminal" | "restore"

/** Applies `action` to `layout`, returning `layout` unchanged when the action does not apply. */
export function applyLayoutAction(
  layout: ComputerLayout,
  action: LayoutAction,
): ComputerLayout {
  switch (layout) {
    case "split":
      if (action === "hideTerminals") return "agent"
      if (action === "maximizeTerminal") return "terminal"
      return layout
    case "agent":
    case "terminal":
      return action === "restore" ? "split" : layout
  }
}

export function layoutOnStart(
  remembered: ComputerLayout | null | undefined,
): ComputerLayout {
  return remembered ?? "split"
}

/** Stack height shares and fold thresholds, in percent (0–100). */
export interface DividerShares {
  agentShare: number
  dockShare: number
  agentMin: number
  dockMin: number
}

/** Returns the folded layout when a part drops below its minimum share, or null to stay split.
 * Checks the dock first so a stack too short for both minimums keeps the agent. */
export function foldForDivider(
  shares: DividerShares,
): Exclude<ComputerLayout, "split"> | null {
  if (shares.dockShare < shares.dockMin) return "agent"
  if (shares.agentShare < shares.agentMin) return "terminal"
  return null
}

/** Mirrors `dux_core::agent_tabs::strips_shown`; both strips show together so heights align. */
export function shouldShowStackStrips(
  tabs: readonly { id: string }[],
  terminalCount: number,
  alwaysShow = false,
): boolean {
  return shouldShowTabStrip(tabs, alwaysShow) || terminalCount >= 2
}

export interface PhoneViewInputs {
  terminalCount: number
  addressNamesTerminal: boolean
  /** The agent's first tab is not running. */
  agentStopped: boolean
  anyTerminalRunning: boolean
  remembered: PhoneView | null | undefined
}

/** Chooses the initial phone view; a URL naming a missing terminal still opens `"terminals"`
 * so its not-found screen renders instead of falling back to the agent. */
export function resolvePhoneView(inputs: PhoneViewInputs): PhoneView {
  if (inputs.addressNamesTerminal) return "terminals"
  if (inputs.terminalCount === 0) return "agent"
  if (inputs.agentStopped && inputs.anyTerminalRunning) return "terminals"
  return inputs.remembered ?? "agent"
}

export type PartCue = "attention" | "failed" | "working" | "plain"

export interface PhoneSwitch {
  shows: PhoneView
  count: number | null
  cue: PartCue
}

/** Model for the phone agent/terminals switch targeting the off-screen part, or null with no
 * terminals; `closing` counts the dock's closing terminals, which its strip draws too. */
export function phoneSwitch(
  view: PhoneView,
  session: Pick<
    SessionView,
    "needs_attention" | "status" | "working" | "typing" | "turn_failed_unseen"
  >,
  terminals: readonly TerminalView[],
  closing = 0,
): PhoneSwitch | null {
  const count = terminals.length + closing
  if (count === 0) return null
  if (view === "agent") {
    const running = terminals.some((t) => terminalStateWord(t).label === "Running")
    return { shows: "terminals", count, cue: running ? "working" : "plain" }
  }
  const row = agentRowVisual(
    session.status,
    session.working,
    session.needs_attention,
    session.typing,
    session.turn_failed_unseen,
  )
  const cue: PartCue = row.attention
    ? "attention"
    : row.failed
      ? "failed"
      : row.working
        ? "working"
        : "plain"
  return { shows: "agent", count: null, cue }
}

/** Mounting behavior for the agent's active tab: `"live"` attaches, `"startsOnSight"`
 * starts when shown, and `"dormant"` stays on its card until started explicitly. */
export type AgentTabState = "live" | "startsOnSight" | "dormant"

export type StackPresentation = (
  | { surface: "computer"; layout: ComputerLayout }
  | { surface: "phone"; view: PhoneView }
) & { agentTab: AgentTabState }

export type StackParts = Record<StackPart, boolean> & {
  /** Whether the agent pane may open a PTY socket; subscribing launches a dormant PTY even
   * off-screen, so `"startsOnSight"` only gets a socket while the agent part is visible. */
  agentLiveSocket: boolean
}

/** Visibility and socket gating for mounted stack parts; off-screen parts must not claim a row or raise attention. */
export function partsOnScreen(presentation: StackPresentation): StackParts {
  const shown = shownParts(presentation)
  const agentLiveSocket =
    presentation.agentTab === "live" ||
    (presentation.agentTab === "startsOnSight" && shown.agent)
  return { ...shown, agentLiveSocket }
}

function shownParts(
  presentation: StackPresentation,
): Record<StackPart, boolean> {
  if (presentation.surface === "phone") {
    const dock = presentation.view === "terminals"
    return { agent: !dock, dock }
  }
  switch (presentation.layout) {
    case "split":
      return { agent: true, dock: true }
    case "agent":
      return { agent: true, dock: false }
    case "terminal":
      return { agent: false, dock: true }
  }
}

export interface StackOpeningInputs {
  addressTerminal: string | null | undefined
  rememberedTerminal: string | null | undefined
  rememberedLayout: ComputerLayout | null | undefined
  /** The live dock terminals, in dock order. */
  dockTerminals: readonly string[]
  /** The agent's first tab is not running. */
  agentStopped: boolean
  anyTerminalRunning: boolean
}

export interface StackOpening {
  activeTerminal: string | null
  terminalNotFound: boolean
  layout: ComputerLayout
  rememberTerminal: string | null
  /** True when a bare agent URL resolved to a remembered terminal and should replace history in place. */
  rewriteAddress: boolean
}

/** Resolves initial dock terminal and layout; URL address wins over remembered state.
 * A missing remembered terminal is dropped, while a missing URL terminal sets `terminalNotFound`. */
export function resolveStackOpening(inputs: StackOpeningInputs): StackOpening {
  const live = inputs.dockTerminals
  const named = inputs.addressTerminal ?? null
  const remembered =
    inputs.rememberedTerminal != null &&
    live.includes(inputs.rememberedTerminal)
      ? inputs.rememberedTerminal
      : null

  let activeTerminal: string | null
  let terminalNotFound = false
  let rewriteAddress = false
  let rememberTerminal: string | null
  if (named !== null) {
    terminalNotFound = !live.includes(named)
    activeTerminal = terminalNotFound ? null : named
    rememberTerminal = terminalNotFound ? remembered : named
  } else {
    activeTerminal = remembered ?? live[0] ?? null
    rewriteAddress = remembered !== null
    rememberTerminal = remembered
  }

  return {
    activeTerminal,
    terminalNotFound,
    layout: openingLayout(inputs, named !== null),
    rememberTerminal,
    rewriteAddress,
  }
}

// Keep the dock open for a URL-named terminal even if missing, so the not-found screen renders.
function openingLayout(
  inputs: StackOpeningInputs,
  addressNamesTerminal: boolean,
): ComputerLayout {
  if (inputs.agentStopped && inputs.anyTerminalRunning) return "terminal"
  if (addressNamesTerminal) {
    return inputs.rememberedLayout === "terminal" ? "terminal" : "split"
  }
  if (inputs.dockTerminals.length === 0) return "agent"
  return inputs.rememberedLayout ?? "split"
}

/** Resolves the active typing target: `chosen` if still on screen, else the first on-screen part or null.
 * Shared by keystroke routing and header/menu state so off-screen parts never receive input. */
export function stackTypingTarget(
  parts: readonly { id: string; onScreen?: boolean }[],
  chosen: string | null,
): string | null {
  const onScreen = parts.filter((part) => part.onScreen !== false)
  if (chosen !== null && onScreen.some((part) => part.id === chosen)) return chosen
  return onScreen[0]?.id ?? null
}
