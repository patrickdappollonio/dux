import type { SessionView } from "./types"

/** Count of sessions needing attention (already rolled up across each agent's tabs by the server). */
export function attentionCount(sessions: SessionView[]): number {
  let count = 0
  for (const s of sessions) {
    if (s.needs_attention) count += 1
  }
  return count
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
