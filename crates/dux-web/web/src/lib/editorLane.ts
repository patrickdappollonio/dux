// Serializes mutating operations per file so overlapping responses cannot clobber
// each other; kept at page scope so in-flight ops outlive closing the editor.

import { useSyncExternalStore } from "react"

export type LaneOp = "save" | "convert" | "reopen" | "reload" | "freshness"

const lanes = new Map<string, { op: LaneOp; id: number }>()
const listeners = new Set<() => void>()
let nextId = 0

function changed(): void {
  for (const listener of listeners) listener()
}

export function laneKey(rootKey: string, path: string): string {
  return `${rootKey}\u0000${path}`
}

// Acquires the file's lane or returns null if busy; the returned release is
// single-use and scoped to this acquisition so late calls cannot free a later holder.
export function acquireLane(key: string, op: LaneOp): (() => void) | null {
  if (lanes.has(key)) return null
  nextId += 1
  const id = nextId
  lanes.set(key, { op, id })
  changed()
  let released = false
  return () => {
    if (released) return
    released = true
    if (lanes.get(key)?.id === id) {
      lanes.delete(key)
      changed()
    }
  }
}

export function laneBusy(key: string): LaneOp | undefined {
  return lanes.get(key)?.op
}

export function subscribeLanes(listener: () => void): () => void {
  listeners.add(listener)
  return () => listeners.delete(listener)
}

export function useLaneBusy(key: string | null): LaneOp | undefined {
  return useSyncExternalStore(subscribeLanes, () =>
    key === null ? undefined : laneBusy(key),
  )
}

// For tests only: the lanes are page-lifetime state.
export function resetLanes(): void {
  lanes.clear()
  changed()
}

export function laneOpWords(op: LaneOp): string {
  switch (op) {
    case "save":
      return "a save"
    case "convert":
      return "a save in another encoding"
    case "reopen":
      return "a reopen in another encoding"
    case "reload":
    case "freshness":
      return "a reload from disk"
  }
}

// Generous timeout bounding how long a hung request (e.g. FIFO or wedged server)
// can hold a file's lane before failing and releasing it.
export const LANE_DEADLINE_MS = 60_000

export class LaneDeadlineError extends Error {
  readonly op: LaneOp
  constructor(op: LaneOp, ms: number) {
    const seconds = Math.round(ms / 1000)
    super(
      op === "save" || op === "convert"
        ? `the server didn't answer within ${seconds} seconds, so dux stopped waiting; the save may or may not have been written. Reload the file from disk to see what it holds`
        : `the server didn't answer within ${seconds} seconds, so dux stopped waiting and applied nothing`,
    )
    this.name = "LaneDeadlineError"
    this.op = op
  }
}

export function withLaneDeadline<T>(
  request: Promise<T>,
  op: LaneOp,
  ms: number = LANE_DEADLINE_MS,
): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timer = setTimeout(() => reject(new LaneDeadlineError(op, ms)), ms)
    request.then(
      (value) => {
        clearTimeout(timer)
        resolve(value)
      },
      (error: unknown) => {
        clearTimeout(timer)
        reject(error)
      },
    )
  })
}
