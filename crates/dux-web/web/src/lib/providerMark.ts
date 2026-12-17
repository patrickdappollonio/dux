import { type PendingSlotTab, slotTabIdOf } from "@/lib/agentTabs"
import {
  type ConfiguredDropPaste,
  type DropPasteTarget,
  dropPasteProfileFor,
} from "@/lib/fileDrop"
import type { AgentTabView, SessionView } from "@/lib/types"

/** One mark dux ships, named after its file in `assets/provider-marks`. */
export const PROVIDER_MARK_PROGRAMS = {
  claude: ["claude"],
  codex: ["codex"],
  gemini: ["gemini"],
  agy: ["agy"],
  copilot: ["copilot"],
  opencode: ["opencode"],
  grok: ["grok"],
  "cursor-agent": ["cursor-agent"],
  goose: ["goose"],
  amp: ["amp"],
  qwen: ["qwen"],
  kimi: ["kimi"],
  cline: ["cline"],
  "kiro-cli": ["kiro-cli"],
  kilo: ["kilo", "kilocode"],
  vibe: ["vibe"],
  droid: ["droid"],
  auggie: ["auggie"],
} as const satisfies Record<string, readonly string[]>

export type ProviderMark = keyof typeof PROVIDER_MARK_PROGRAMS

// Case-sensitive lookup by program file name; Map avoids Object prototype collisions
// (e.g. a binary named `constructor`).
const PROGRAM_MARKS = new Map<string, ProviderMark>(
  (Object.entries(PROVIDER_MARK_PROGRAMS) as [ProviderMark, readonly string[]][]).flatMap(
    ([mark, programs]) => programs.map((program) => [program, mark] as const),
  ),
)

/** Returns the mark for a program file name, or `null` for the fallback robot;
 * `cursor-agent` omits the generic `agent` alias. */
export function providerMarkForProgram(commandName: string | undefined): ProviderMark | null {
  if (commandName === undefined) return null
  return PROGRAM_MARKS.get(commandName) ?? null
}

export function providerMarkForProvider(
  configured: ConfiguredDropPaste,
  provider: string | undefined,
): ProviderMark | null {
  if (provider === undefined) return null
  return providerMarkForProgram(configured?.[provider]?.command_name)
}

/** Live launched command takes precedence over current config, matching paste-profile resolution. */
export function providerMarkForTab(
  configured: ConfiguredDropPaste,
  tab: Pick<AgentTabView, "provider" | "drop_paste">,
): ProviderMark | null {
  const target: DropPasteTarget = {
    kind: "agent",
    launched: tab.drop_paste,
    provider: tab.provider,
  }
  return providerMarkForProgram(dropPasteProfileFor(configured, target)?.command_name)
}

/** Resolves the agent row's glyph from its session-slot tab (honoring pending local promotions)
 * so switching tabs does not change the row icon; falls back to the session's provider. */
export function providerMarkForSession(
  configured: ConfiguredDropPaste,
  session: SessionView,
  pendingSlotTab: Record<string, PendingSlotTab> = {},
): ProviderMark | null {
  const slotId = slotTabIdOf(session.id, session, pendingSlotTab)
  const slot = (session.tabs ?? []).find((tab) => tab.id === slotId)
  if (slot !== undefined) return providerMarkForTab(configured, slot)
  return providerMarkForProvider(configured, session.provider)
}

/** The mark of the tab a header's assistant chip names; with no such tab, the session's own. */
export function providerMarkForShownTab(
  configured: ConfiguredDropPaste,
  session: SessionView,
  shownTab: AgentTabView | undefined,
  pendingSlotTab: Record<string, PendingSlotTab> = {},
): ProviderMark | null {
  if (shownTab !== undefined) return providerMarkForTab(configured, shownTab)
  return providerMarkForSession(configured, session, pendingSlotTab)
}
