// Gate holding PTY socket attaches until the run-identity probe resolves
// (separate from the store to avoid a store <-> PtySocket import cycle).

let validated = false

const waiters = new Set<() => void>()

/// Subscribe to the gate opening (used by `PtySocket`).
export function onServerValidated(wake: () => void): () => void {
  waiters.add(wake)
  return () => {
    waiters.delete(wake)
  }
}

/// Opens the gate after a boot read or a passing/unknown probe and wakes
/// waiting sockets (a changed run reloads the page instead).
export function noteServerValidated(): void {
  const opened = !validated
  validated = true
  if (!opened) return
  // Snapshot so a callback unsubscribing during dispatch does not perturb iteration.
  for (const wake of [...waiters]) wake()
}

/// Closes the gate on events-socket drop so the next open re-validates.
export function clearServerValidated(): void {
  validated = false
}

/// Whether a PTY socket may attach right now.
export function serverValidated(): boolean {
  return validated
}
