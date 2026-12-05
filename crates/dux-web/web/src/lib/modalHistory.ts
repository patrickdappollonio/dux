// Tracks open modals in open order so browser Back closes the top one.
// Writes no history itself (the store observes changes); kept separate so UI primitives avoid importing store.ts.

export interface OpenModal {
  id: number
  // Cancels without saving; return true to stay open and keep the history entry.
  close: () => boolean | void
  // Called on Back when the modal has no history entry of its own; return true if it
  // handled Back as an internal step (keeping the modal open and re-entering the page).
  step: () => boolean
  // True once the modal's history entry is consumed (closed by Back or navigated past);
  // a spent modal still open gets no replacement entry.
  spent: boolean
}

let modals: OpenModal[] = []
let nextId = 1
let listener: (() => void) | null = null

export function registerModal(
  close: () => boolean | void,
  step: () => boolean = () => false,
): () => void {
  const modal: OpenModal = { id: nextId++, close, step, spent: false }
  modals = [...modals, modal]
  listener?.()
  return () => {
    if (!modals.includes(modal)) return
    modals = modals.filter((m) => m !== modal)
    listener?.()
  }
}

// The modals open now, oldest first.
export function openModals(): readonly OpenModal[] {
  return modals
}

// Closes matching modals newest first, marking others spent; returns ids that returned true to stay open.
export function closeModals(ids: readonly number[]): number[] {
  const closing = modals.filter((m) => ids.includes(m.id)).reverse()
  const held: number[] = []
  for (const modal of closing) {
    if (modal.close() === true) held.push(modal.id)
    else modal.spent = true
  }
  return held
}

// Marks modals spent without closing them when the page navigates underneath.
export function spendModals(ids: readonly number[]): void {
  for (const modal of modals) {
    if (ids.includes(modal.id)) modal.spent = true
  }
}

// Registers the single store listener (overwrites any previous listener).
export function onModalsChange(run: () => void): void {
  listener = run
}
