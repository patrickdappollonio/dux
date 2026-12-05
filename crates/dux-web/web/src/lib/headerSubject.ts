import { formatRegularCount } from "./formatRegularCount"

// Pure model for the header metadata chip strip shared across agent and terminal variants.
// Glyphs replace visible labels, so every chip carries a non-empty `label` for hover tooltips.

export const CAPTION_SEPARATOR = " · "

// Render order of header chips; `terminal` serves both agent terminal counts and focused terminal names.
export type HeaderChipKind =
  | "project"
  | "agent"
  | "branch"
  | "terminal"
  | "assistant"
  | "directory"

// `primary` marks the single navigation chip that truncates last.
export interface HeaderChip {
  kind: HeaderChipKind
  label: string
  value: string
  hint?: string
  primary?: boolean
}

export const ASSISTANT_HINT = "change it in the agent menu"

export function captionText(
  parts: readonly (string | null | undefined)[],
): string {
  return parts.filter((p): p is string => !!p).join(CAPTION_SEPARATOR)
}

export function headerChipTooltip(chip: HeaderChip, truncated: boolean): string {
  return captionText([chip.label, truncated ? chip.value : null, chip.hint])
}

export function terminalCountCaption(count: number): string | null {
  if (count <= 0) return null
  return formatRegularCount(count, "terminal")
}

export interface AgentChipsInput {
  name: string
  provider: string
  projectName?: string | null
  // Home-collapsed folder for a standalone agent; mutually exclusive with `projectName`.
  folderLabel?: string | null
  branchName: string | null
  // Creation branch; omitted by older servers and absent for standalone agents.
  initialBranch?: string | null
  terminalCount?: number
  // Pass "none" when a focused terminal owns the primary chip slot.
  primary?: "agent" | "none"
}

function branchDrifted(input: AgentChipsInput): boolean {
  return (
    !!input.branchName &&
    !!input.initialBranch &&
    input.initialBranch !== input.branchName
  )
}

// Omitted when the branch matches the agent name unless drifted, so the drift hint still has a chip.
export function branchChip(input: AgentChipsInput): HeaderChip | null {
  if (!input.branchName) return null
  const drifted = branchDrifted(input)
  if (input.branchName === input.name && !drifted) return null
  return {
    kind: "branch",
    label: "Branch",
    value: input.branchName,
    hint: drifted ? `originally ${input.initialBranch}` : undefined,
  }
}

export function agentHeaderChips(input: AgentChipsInput): HeaderChip[] {
  const chips: HeaderChip[] = []
  if (input.projectName) {
    chips.push({ kind: "project", label: "Project", value: input.projectName })
  } else if (input.folderLabel) {
    chips.push(directoryChip(input.folderLabel))
  }
  chips.push({
    kind: "agent",
    label: "Agent",
    value: input.name,
    primary: input.primary !== "none",
  })
  const branch = branchChip(input)
  if (branch) chips.push(branch)
  const count = input.terminalCount ?? 0
  if (count > 0) {
    chips.push({ kind: "terminal", label: "Terminals", value: formatRegularCount(count, "terminal") })
  }
  chips.push({
    kind: "assistant",
    label: "Assistant",
    value: input.provider,
    hint: ASSISTANT_HINT,
  })
  return chips
}

export function focusedTerminalChip(
  title: string,
  siblingCount: number,
): HeaderChip {
  const count = siblingCount > 1 ? terminalCountCaption(siblingCount) : null
  return {
    kind: "terminal",
    label: "Terminal",
    value: title,
    hint: count ?? undefined,
    primary: true,
  }
}

export function directoryChip(cwdLabel: string): HeaderChip {
  return { kind: "directory", label: "Directory", value: cwdLabel }
}

// Phone drops chips whose glyphs rely on hover tooltips (branch, terminal count).
const PHONE_CHIP_KINDS: readonly HeaderChipKind[] = [
  "project",
  "directory",
  "agent",
  "assistant",
]

export function mobileHeaderLanes(input: AgentChipsInput): {
  lead: HeaderChip
  rest: HeaderChip[]
} {
  const chips = agentHeaderChips(input).filter((c) =>
    PHONE_CHIP_KINDS.includes(c.kind),
  )
  // Fallback only satisfies TypeScript; `agentHeaderChips` always emits an agent chip.
  const lead = chips.find((c) => c.kind === "agent") ?? chips[0]
  return { lead, rest: chips.filter((c) => c !== lead) }
}
