import type { SessionStatus } from "@/lib/types"

export const ATTENTION_LOOK = "text-cyan-100 motion-safe:animate-attention-pulse motion-reduce:animate-none"
/** The attention pulse in the error color: a failed turn nobody has looked at. */
export const FAILED_LOOK = "text-dux-error motion-safe:animate-attention-pulse motion-reduce:animate-none"

/** Resolves visual cue flags for an agent row; `working` matches `stateWord`'s
 *  priority ladder so a row never pulses while showing a higher-priority state. */
export function agentRowVisual(
  status: SessionStatus,
  working: boolean,
  needsAttention = false,
  typing = false,
  failedUnseen = false,
): { working: boolean; dimmed: boolean; attention: boolean; typing: boolean; failed: boolean } {
  const active = status === "active"
  const isTyping = active && typing
  return {
    // Suppresses the pulse under typing/attention so one cue shows at a time;
    // stacking the pulse inside the wrapper's attention blink multiplies opacity dips.
    working: active && working && !isTyping && !needsAttention && !failedUnseen,
    dimmed: !active,
    attention: needsAttention,
    typing: isTyping,
    // A failed turn nobody has looked at pulses red, below needs-you.
    failed: failedUnseen && !needsAttention,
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
  failed = false,
): string {
  if (needsAttention) return "text-cyan-100"
  return failed ? "text-dux-error" : STATUS_DOT_COLOR[status]
}
