// Tags dux's replayed DOM events so capture-phase intercepts ignore them; uses
// a WeakSet instead of `isTrusted` because jsdom and assistive tech are untrusted.

const duxReplays = new WeakSet<Event>()

export function markDuxReplay<T extends Event>(event: T): T {
  duxReplays.add(event)
  return event
}

export function isDuxReplay(event: Event): boolean {
  return duxReplays.has(event)
}
