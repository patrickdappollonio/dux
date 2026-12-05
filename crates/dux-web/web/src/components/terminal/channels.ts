// Synchronous mutable channels shared between terminal machines mid-frame;
// one-way read-only settings belong in `liveValues.ts`.

export type Disposable = { dispose: () => void }

/** Synchronous box for hot-path reads without subscription overhead. */
export type Channel<T> = {
  read: () => T
  write: (value: T) => void
}

export function channel<T>(initial: T): Channel<T> {
  let value = initial
  return {
    read: () => value,
    write: (next) => {
      value = next
    },
  }
}

/** One-shot Ctrl/Alt latch written by the input surface, read synchronously by key/`onData` handlers. */
export type ModifierLatch = Channel<{ ctrl: boolean; alt: boolean }>

/** Whether this client drives the PTY; written synchronously by ownership for write and resize gates. */
export type OwnershipVerdict = Channel<boolean>

/** PTY-socket connection id (`null` = not us), written by socket handlers for handover and uploads. */
export type ConnectionIdentity = Channel<string | null>

/** Arms ownership transfer for the next confirmed resize write (cleared on close,
 * owner frame, or teardown); `expectedOwner` conditions self-succession. */
export type TakeoverIntent = {
  read: () => boolean
  expectedOwner: () => string | undefined
  arm: (expectedOwner?: string) => void
  clear: () => void
}
