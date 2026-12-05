// Publishes run-identity probe results to pane state keyed by server counters.
// Socket admission is a separate policy in `serverValidated.ts`.

export type ServerRunProbe =
  | "same"
  /// Different run; page is reloading and old server counters are stale.
  | "changed"
  /// Probe failed or unanswered; neither confirms nor refutes sameness.
  | "unknown"

/// Opaque stamp for a server run; check validity with `runIdentityConfirmedAs`.
export type RunStamp = number

// Increments only on a confirmed run change (when server counters reset).
let runStamp: RunStamp = 1

// True at load and after `"same"` (which compares against boot); false
// after `"changed"` or `"unknown"`.
let runConfirmed = true

export function currentRunStamp(): RunStamp {
  return runStamp
}

/// Whether a memory stamped with `stamp` may be used now: the run must
/// match and be confirmed, not merely unrefuted.
export function runIdentityConfirmedAs(stamp: RunStamp): boolean {
  return runConfirmed && stamp === runStamp
}

const changedListeners = new Set<() => void>()
const unconfirmedListeners = new Set<() => void>()

export function onServerRunChanged(cb: () => void): () => void {
  changedListeners.add(cb)
  return () => {
    changedListeners.delete(cb)
  }
}

/// Subscribe to `"changed"` or `"unknown"` probe results.
export function onServerRunUnconfirmed(cb: () => void): () => void {
  unconfirmedListeners.add(cb)
  return () => {
    unconfirmedListeners.delete(cb)
  }
}

/// Publishes a probe result from the store; snapshots listener sets so
/// unsubscribing during dispatch does not perturb iteration.
export function noteServerRunProbe(result: ServerRunProbe): void {
  if (result === "same") {
    runConfirmed = true
    return
  }
  runConfirmed = false
  if (result === "changed") {
    runStamp += 1
    for (const cb of [...changedListeners]) cb()
  }
  for (const cb of [...unconfirmedListeners]) cb()
}
