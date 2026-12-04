import { type PendingSlotTab, slotTabIdOf } from "@/lib/agentTabs"
import {
  type ConfiguredDropPaste,
  type DropPasteTarget,
  dropPasteProfileFor,
} from "@/lib/fileDrop"
import type { AgentTabView, SessionView } from "@/lib/types"

/// One mark dux ships, named after its file in `assets/provider-marks`.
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

// Keyed by program file name, which the server derives from the provider's
// command. A Map, not a plain object, so a command named after an Object
// prototype member cannot resolve to an entry; the lookup is exactly the file
// name on disk, so it is case-sensitive.
const PROGRAM_MARKS = new Map<string, ProviderMark>(
  (Object.entries(PROVIDER_MARK_PROGRAMS) as [ProviderMark, readonly string[]][]).flatMap(
    ([mark, programs]) => programs.map((program) => [program, mark] as const),
  ),
)

/// The mark for a program's file name, or `null` for the robot. `cursor-agent`
/// matches only that name: its source also lists `agent`, which is too generic
/// to identify a tool.
export function providerMarkForProgram(commandName: string | undefined): ProviderMark | null {
  if (commandName === undefined) return null
  return PROGRAM_MARKS.get(commandName) ?? null
}

/// The mark a provider's config names, for a picker that has a provider name and
/// the bootstrap document but no launched tab.
export function providerMarkForProvider(
  configured: ConfiguredDropPaste,
  provider: string | undefined,
): ProviderMark | null {
  if (provider === undefined) return null
  return providerMarkForProgram(configured?.[provider]?.command_name)
}

/// The mark for one tab: what its live process launched with wins over what
/// config says now, exactly as the tab's paste profile resolves.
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

/// The mark an agent stands for: its session-slot tab, the one `SessionView.provider`
/// names, wherever that tab sits in the strip. An agent's tabs may run different
/// providers; the row's single glyph is the slot tab's tool, so it does not
/// change when the user looks at another tab. The slot is read through
/// `slotTabIdOf`, so a promotion this client just performed wins over a session
/// document that has not caught up. With no slot tab in the list yet, the
/// session's own provider is the fallback.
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
