// In-memory auth banner dismissals for the current page load (reset on reload).

import { useSyncExternalStore } from "react"

export type AuthBannerId = "no_auth" | "weak"

// Replaced on each change so useSyncExternalStore detects updates by reference.
let dismissed: ReadonlySet<AuthBannerId> = new Set()
const listeners = new Set<() => void>()

export function dismissBanner(id: AuthBannerId): void {
  if (dismissed.has(id)) return
  dismissed = new Set([...dismissed, id])
  for (const l of [...listeners]) l()
}

function subscribe(l: () => void): () => void {
  listeners.add(l)
  return () => listeners.delete(l)
}

function snapshot(): ReadonlySet<AuthBannerId> {
  return dismissed
}

export function useDismissedBanners(): ReadonlySet<AuthBannerId> {
  return useSyncExternalStore(subscribe, snapshot, snapshot)
}

/// Test seam: forget every dismissal.
export function resetBannerDismissals(): void {
  dismissed = new Set()
  for (const l of [...listeners]) l()
}
