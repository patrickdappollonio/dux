// Holds row-mutating requests while a Take-over claim rides the reconnecting
// PTY socket's first resize, settled by `components/terminal/ownership.ts`.

import { useSyncExternalStore } from "react"

import { rowKeyOfTerminalRow, terminalRowKeyOf } from "./paneCover"

export const TAKEOVER_WAIT_MS = 4000

type Outcome = "landed" | "failed"

const flights = new Map<string, Promise<Outcome>>()
const listeners = new Set<() => void>()

function changed(): void {
  for (const listener of [...listeners]) listener()
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => listeners.delete(listener)
}

// Opens a flight for a `paneCover` row key and returns its settler (`true` on
// claim, `false` on loss); duplicate or superseded settles are no-ops.
export function beginTakeoverFlight(row: string): (landed: boolean) => void {
  let settle: (outcome: Outcome) => void = () => {}
  const flight = new Promise<Outcome>((resolve) => {
    settle = resolve
  })
  flights.set(row, flight)
  changed()
  return (landed) => {
    if (flights.get(row) === flight) {
      flights.delete(row)
      changed()
    }
    settle(landed ? "landed" : "failed")
  }
}

// Extracts `paneCover` row keys from the URL; body-only routes (file drops,
// terminal reorders) call `takeoverRefusalForRows` directly instead.
function rowsOfRequest(path: string): string[] {
  const [route] = path.split("?", 1)
  const segments = (route ?? "").split("/").map((segment) => {
    try {
      return decodeURIComponent(segment)
    } catch {
      return segment
    }
  })
  const after = (name: string): string | undefined => {
    const at = segments.indexOf(name)
    return at === -1 ? undefined : segments[at + 1]
  }
  const session = after("sessions")
  if (session !== undefined && session !== "") return [`agent:${session}`]
  const row = after("terminal-rows")
  if (row !== undefined && row !== "") return [rowKeyOfTerminalRow(row)]
  const terminal = after("terminals")
  if (terminal === "reorder") return []
  if (terminal !== undefined && terminal !== "") return [terminalRowKeyOf(terminal)]
  return []
}

export function takeoverInFlight(row: string): boolean {
  return flights.has(row)
}

export function useTakeoverInFlight(row: string): boolean {
  return useSyncExternalStore(subscribe, () => flights.has(row))
}

// Returns synchronous `null` when idle so requests leave in the same turn;
// otherwise resolves to `null` once claimed or a refusal sentence unsent.
export function takeoverRefusalFor(path: string): Promise<string | null> | null {
  if (flights.size === 0) return null
  return refusalForRows(rowsOfRequest(path))
}

export function takeoverRefusalForRow(row: string): Promise<string | null> | null {
  return refusalForRows([row])
}

export function takeoverRefusalForRows(rows: readonly string[]): Promise<string | null> | null {
  return refusalForRows(rows)
}

function refusalForRows(rows: readonly string[]): Promise<string | null> | null {
  const waits = rows
    .map((row) => flights.get(row))
    .filter((found) => found !== undefined)
    .map(settled)
  if (waits.length === 0) return null
  return Promise.all(waits).then((said) => said.find((s) => s !== null) ?? null)
}

async function settled(flight: Promise<Outcome>): Promise<string | null> {
  let timer: ReturnType<typeof setTimeout> | undefined
  const late = new Promise<"late">((resolve) => {
    timer = setTimeout(() => resolve("late"), TAKEOVER_WAIT_MS)
  })
  const outcome = await Promise.race([flight, late])
  clearTimeout(timer)
  switch (outcome) {
    case "landed":
      return null
    case "failed":
      return "This device's take-over of it did not go through, so this was not sent and nothing was changed. Take it over again, then retry."
    case "late":
      return "This device is still taking it over, so this was not sent and nothing was changed. Try again in a moment."
  }
}
