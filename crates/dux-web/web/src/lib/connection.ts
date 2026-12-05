// Holds the `/ws` connection id in its own module to avoid socket/REST import cycles.
// Cleared to null while disconnected so REST calls omit `X-Connection-Id` rather than routing to a dead socket.
let connectionId: string | null = null

// The last id this tab held, kept across a drop: the next events socket names it
// (`?after=`) so the server hands the lost connection's attachments to the new one.
let previousConnectionId: string | null = null

// The most a terminal socket waits for this tab's events id, which keeps the tab out
// of its own way when it deletes or stops what it shows; `connected` arrives far sooner.
export const CONNECTION_ID_WAIT_MS = 1000

let pendingTimer: ReturnType<typeof setTimeout> | null = null
const waiters = new Set<() => void>()

export function setConnectionId(id: string | null): void {
  connectionId = id
  if (id !== null) {
    previousConnectionId = id
    settlePending()
  }
}

/// An events socket is opening with no id yet: terminal sockets hold their
/// open until its `connected` frame names one, or until the wait runs out.
export function noteConnectionIdPending(): void {
  if (connectionId !== null || pendingTimer !== null) return
  pendingTimer = setTimeout(settlePending, CONNECTION_ID_WAIT_MS)
}

export function awaitingConnectionId(): boolean {
  return pendingTimer !== null
}

export function onConnectionIdSettled(wake: () => void): () => void {
  waiters.add(wake)
  return () => {
    waiters.delete(wake)
  }
}

function settlePending(): void {
  if (pendingTimer === null) return
  clearTimeout(pendingTimer)
  pendingTimer = null
  for (const wake of [...waiters]) wake()
}

export function getPreviousConnectionId(): string | null {
  return previousConnectionId
}

export function getConnectionId(): string | null {
  return connectionId
}

export function stampConnectionId(headers: Record<string, string>): void {
  if (connectionId) headers["x-connection-id"] = connectionId
}
