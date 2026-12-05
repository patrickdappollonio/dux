// Coarse relative timestamp for agent rows ("now", "5m", "3h", "4d", "2w").
// Returns "" for unparseable timestamps and "now" for future or sub-45s ones.
export function relativeTime(iso: string, now: number = Date.now()): string {
  const then = Date.parse(iso)
  if (Number.isNaN(then)) return ""
  const deltaMs = now - then
  // Future or sub-minute: a single "now" avoids a jittery seconds counter.
  if (deltaMs < 45_000) return "now"

  const minutes = Math.floor(deltaMs / 60_000)
  if (minutes < 60) return `${minutes}m`

  const hours = Math.floor(deltaMs / 3_600_000)
  if (hours < 24) return `${hours}h`

  const days = Math.floor(deltaMs / 86_400_000)
  if (days < 7) return `${days}d`

  const weeks = Math.floor(days / 7)
  return `${weeks}w`
}
