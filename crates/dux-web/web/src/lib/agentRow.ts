import type { SessionStatus } from "@/lib/types"

export const ATTENTION_LOOK = "text-cyan-100 motion-safe:animate-attention-pulse motion-reduce:animate-none"

/** Resolves visual cue flags for an agent row; `working` matches `stateWord`'s
 *  priority ladder so a row never pulses while showing a higher-priority state. */
export function agentRowVisual(
  status: SessionStatus,
  working: boolean,
  needsAttention = false,
  typing = false,
): { working: boolean; dimmed: boolean; attention: boolean; typing: boolean } {
  const active = status === "active"
  const isTyping = active && typing
  return {
    // Suppresses the pulse under typing/attention so one cue shows at a time;
    // stacking the pulse inside the wrapper's attention blink multiplies opacity dips.
    working: active && working && !isTyping && !needsAttention,
    dimmed: !active,
    attention: needsAttention,
    typing: isTyping,
  }
}

const STATUS_DOT_COLOR: Record<SessionStatus, string> = {
  active: "text-dux-active",
  detached: "text-dux-detached",
  exited: "text-muted-foreground",
}

export function statusDotColorClass(
  status: SessionStatus,
  needsAttention = false,
): string {
  return needsAttention ? "text-cyan-100" : STATUS_DOT_COLOR[status]
}
