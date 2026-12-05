// Maps browser page-lifecycle events to socket actions: `pagehide` closes so bfcache and
// server ownership clear; `pageshow`/`resume` request a non-takeover reopen via `resumeNow`.

export type LifecycleAction = "close" | "reopen" | "park" | "ignore"

/** Maps a window lifecycle event name to a socket action; ignores `pageshow.persisted` because both paths reopen plainly. */
export function lifecycleAction(event: string): LifecycleAction {
  switch (event) {
    case "pagehide":
      return "close"
    case "pageshow":
    case "resume":
      return "reopen"
    case "freeze":
      return "park"
    default:
      return "ignore"
  }
}

export const LIFECYCLE_EVENTS = ["pagehide", "pageshow", "freeze", "resume"] as const

export type LifecycleParticipant = {
  close: () => void
  resumeNow: () => void
  park: () => void
}

const participants = new Set<LifecycleParticipant>()
let attached = false

/** Dispatches one lifecycle event to a participant; exported for direct unit testing. */
export function applyLifecycle(
  participant: LifecycleParticipant,
  event: string,
): LifecycleAction {
  const action = lifecycleAction(event)
  switch (action) {
    case "close":
      participant.close()
      break
    case "reopen":
      participant.resumeNow()
      break
    case "park":
      participant.park()
      break
    case "ignore":
      break
  }
  return action
}

function onLifecycleEvent(ev: Event): void {
  for (const participant of [...participants]) {
    applyLifecycle(participant, ev.type)
  }
}

/** Enrols a socket and returns an unregister callback that short-lived callers (PTY sockets) must invoke on cleanup. */
export function registerPageLifecycle(
  participant: LifecycleParticipant,
): () => void {
  participants.add(participant)
  // Guarded on the METHOD, not the global: off-browser there is no window, and
  // some test harnesses stub a partial one.
  if (
    !attached &&
    typeof window !== "undefined" &&
    typeof window.addEventListener === "function"
  ) {
    attached = true
    for (const event of LIFECYCLE_EVENTS) {
      window.addEventListener(event, onLifecycleEvent)
    }
  }
  return () => {
    participants.delete(participant)
  }
}
