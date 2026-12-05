import { coverOwnsThePane, type AttachCover } from "./attachCover"
import { createKeyedRegistry } from "./keyedRegistry"
import { terminalRowOf } from "./terminals"

// Keyed registry of pane attach covers and row-level driver state for chrome outside each pane.
// A row reads as watched while any mounted pane shows a server-confirmed take-over card.

/** Who drives a pane's pty on the server's word: `"pending"` before reply,
 * `"reconnecting"` while a driving pane is disconnected, `null` once lost. */
export type PaneDriver = "this" | "other" | "nobody" | "pending" | "reconnecting" | null

export type RowBlock = "other" | "nobody" | "reconnecting" | "pending"

// Boxed as an object so `keyedRegistry` distinguishes two registrations with identical fields.
interface CoverEntry {
  kind: AttachCover["kind"]
  row: string
  driver: PaneDriver
  device: string | null
}

const covers = createKeyedRegistry<CoverEntry>()

// Pending take-over claim keyed by row; lets the row read as driven until sibling panes receive the server's answer.
interface RowClaim {
  ptyId: string
}

const claims = createKeyedRegistry<RowClaim>()

export function agentRowKey(sessionId: string): string {
  return `agent:${sessionId}`
}

export function rowKeyOfTerminalRow(rowId: string): string {
  return `terminal-row:${rowId}`
}

export function terminalRowKeyOf(terminalId: string): string {
  const row = terminalRowOf(terminalId)
  return row === null ? `terminal:${terminalId}` : rowKeyOfTerminalRow(row)
}

export function rowKeyOfPart(
  part:
    | { kind: "agent"; sessionId: string }
    | { kind: "terminal"; id: string; owner: { kind: string; sessionId?: string } },
): string {
  if (part.kind === "agent") return agentRowKey(part.sessionId)
  return part.owner.kind === "session" && part.owner.sessionId !== undefined
    ? agentRowKey(part.owner.sessionId)
    : terminalRowKeyOf(part.id)
}

export function rowKeyOfTarget(
  target:
    | { kind: "agent"; sessionId: string }
    | { kind: "terminal"; terminalId: string; owner: { kind: string; sessionId?: string } },
): string {
  return target.kind === "agent"
    ? agentRowKey(target.sessionId)
    : rowKeyOfPart({ kind: "terminal", id: target.terminalId, owner: target.owner })
}

/** Publishes a pane's cover and returns an identity-scoped cleanup; omitting `driver`
 * defaults `"card"` to `"other"` and every other cover kind to `null`. */
export function registerPaneCover(
  ptyId: string,
  kind: AttachCover["kind"],
  opts: { row?: string; driver?: PaneDriver; device?: string | null } = {},
): () => void {
  const driver = opts.driver !== undefined ? opts.driver : kind === "card" ? "other" : null
  return covers.register(ptyId, {
    kind,
    row: opts.row ?? `pty:${ptyId}`,
    driver,
    device: driver === "other" ? (opts.device ?? null) : null,
  })
}

/** Marks `row` as claimed via `ptyId` so it reads as driven until `ptyId` falls back under a card or box. */
export function registerRowClaim(row: string, ptyId: string): () => void {
  return claims.register(row, { ptyId })
}

export function paneCoverFor(
  ptyId: string,
): { kind: AttachCover["kind"]; cardHeard: boolean } | undefined {
  const entry = covers.read(ptyId)
  return entry === undefined
    ? undefined
    : { kind: entry.kind, cardHeard: cardHeard(entry) }
}

function cardHeard(entry: CoverEntry): boolean {
  return (
    entry.kind === "card" &&
    (entry.driver === "other" || entry.driver === "nobody" || entry.driver === "this")
  )
}

function claimHolds(row: string): boolean {
  const claim = claims.read(row)
  if (claim === undefined) return false
  const presser = covers.read(claim.ptyId)
  return (
    presser !== undefined &&
    presser.row === row &&
    (presser.kind === "none" || presser.kind === "spinner")
  )
}

function rowEntries(row: string): CoverEntry[] {
  return Array.from(covers.values()).filter((entry) => entry.row === row)
}

/** Returns true when a row's active claim has resolved, failed, or its claiming pane unmounted (false if unclaimed). */
export function rowClaimSpent(row: string): boolean {
  const claim = claims.read(row)
  if (claim === undefined) return false
  const presser = covers.read(claim.ptyId)
  return (
    presser === undefined ||
    presser.kind === "card" ||
    presser.kind === "box" ||
    !rowEntries(row).some(cardHeard)
  )
}

export function rowWatchedFor(row: string | null): boolean {
  if (row === null || claimHolds(row)) return false
  return rowEntries(row).some(cardHeard)
}

/** Returns why changes to `row` are blocked, `null` when allowed, or `undefined` when no pane can say. */
export function rowBlockFor(row: string | null): RowBlock | null | undefined {
  if (row === null) return undefined
  if (claimHolds(row)) return null
  const drivers = rowEntries(row).map((entry) => entry.driver)
  if (drivers.includes("other")) return "other"
  if (drivers.includes("nobody")) return "nobody"
  if (drivers.includes("this")) return null
  if (drivers.includes("reconnecting")) return "reconnecting"
  if (drivers.includes("pending")) return "pending"
  return undefined
}

export function rowDriverDevice(row: string): string | null {
  return rowEntries(row).find((entry) => entry.device !== null)?.device ?? null
}

export type RowWatch = {
  watched: boolean
  /** Reason changes are blocked, `null` when allowed, or `undefined` when unknown. */
  block: RowBlock | null | undefined
}

export function useRowWatch(row: string | null): RowWatch {
  covers.useVersion()
  claims.useVersion()
  return { watched: rowWatchedFor(row), block: rowBlockFor(row) }
}

export function useAgentRowWatch(sessionId: string | null | undefined): RowWatch {
  return useRowWatch(sessionId == null ? null : agentRowKey(sessionId))
}

export function subscribePaneCovers(listener: () => void): () => void {
  const fromCovers = covers.subscribe(listener)
  const fromClaims = claims.subscribe(listener)
  return () => {
    fromCovers()
    fromClaims()
  }
}

/** True when `ptyId` has a full-pane cover or `row` is watched (covering dormant tabs). */
export function usePaneCoverOwned(ptyId: string | null, row: string | null = null): boolean {
  covers.useVersion()
  claims.useVersion()
  return paneCoverOwnedFor(ptyId) || rowWatchedFor(row)
}

export function useAnyPaneCoverOwned(ptyIds: readonly string[]): boolean {
  covers.useVersion()
  claims.useVersion()
  return ptyIds.some((id) => paneCoverOwnedFor(id))
}

/** True once a pane has published for `ptyId`, letting animated chrome distinguish
 * "uncovered" from a late-mounting pane's first publish. */
export function usePaneCoverKnown(ptyId: string | null): boolean {
  covers.useVersion()
  return ptyId !== null && covers.read(ptyId) !== undefined
}

export function paneCoverOwnedFor(ptyId: string | null): boolean {
  const entry = ptyId === null ? undefined : covers.read(ptyId)
  return entry !== undefined && (coverOwnsThePane(entry) || rowWatchedFor(entry.row))
}

/** Test-only: forget every registration between cases. */
export function resetPaneCovers(): void {
  covers.reset()
  claims.reset()
}
