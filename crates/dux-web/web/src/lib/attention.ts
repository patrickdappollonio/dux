import type { SessionView } from "./types"

/** Whether an agent calls the person: it needs them, or has a failed turn nobody has
 * looked at (both already rolled up across the agent's tabs by the server). */
function calls(s: SessionView): boolean {
  return s.needs_attention || s.turn_failed_unseen === true
}

/** Count of sessions calling the person. */
export function attentionCount(sessions: SessionView[]): number {
  let count = 0
  for (const s of sessions) {
    if (calls(s)) count += 1
  }
  return count
}

/** What the favicon's one dot says: needs-you wins over a failure, null when nobody calls. */
export type AttentionCall = "needs_you" | "failed"

export function attentionCall(sessions: SessionView[]): AttentionCall | null {
  if (sessions.some((s) => s.needs_attention)) return "needs_you"
  return sessions.some(calls) ? "failed" : null
}

/** Attention count for this surface; standalone editor tabs report 0 so attention stays on the workspace tab. */
export function attentionCountForSurface(
  sessions: SessionView[],
  standaloneEditor: boolean,
): number {
  return standaloneEditor ? 0 : attentionCount(sessions)
}

export function formatTabTitle(baseTitle: string, count: number): string {
  return count > 0 ? `(${count}) ${baseTitle}` : baseTitle
}
