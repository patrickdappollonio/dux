// Who a destructive change would cut off, read from the server's `409 attached`
// refusal. dux-core's `attached_prose` builds the same sentences; prose_cross_language.json pins both.

import { sessionLabel } from "./agentWorkspace"
import { tabProseLabel } from "./agentTabs"
import { closingTerminalOf } from "./closing"
import { deviceLabel } from "./deviceLabel"
import { chip, type Prose, type ProseSegment } from "./prose"
import type { ClosingTerminalView, SessionView, TerminalView } from "./types"

/** One attachment in the way, as the server sends it. */
export interface AttachedBlocker {
  surface: "browser" | "terminal_ui"
  /** The raw `User-Agent`, or the terminal UI's fixed label. */
  device: string | null
  address: string | null
  verified: boolean
  /** True while actively driving; false during the dropped-connection grace window. */
  driving: boolean
  target: { kind: "tab" | "terminal"; id: string; agent?: string }
  /** Who this is, sent back to go ahead over exactly the blockers shown. */
  key: string
}

/** Raised for a 409 attached refusal when another device is using or recently dropped the target. */
export class AttachedError extends Error {
  readonly status = 409
  readonly blockers: AttachedBlocker[]
  constructor(blockers: AttachedBlocker[]) {
    super(
      blockers.every((blocker) => blocker.driving)
        ? "Someone else is using this right now, so dux did not go ahead and nothing was changed."
        : blockers.some((blocker) => blocker.driving)
          ? "Someone else is using this right now, or was until their connection dropped a moment ago, so dux did not go ahead and nothing was changed."
          : "Someone was using this until their connection dropped a moment ago, so dux did not go ahead and nothing was changed.",
    )
    this.name = "AttachedError"
    this.blockers = blockers
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null
}

function blockerFrom(value: unknown): AttachedBlocker | null {
  if (!isRecord(value) || !isRecord(value.target)) return null
  const { target } = value
  if (target.kind !== "tab" && target.kind !== "terminal") return null
  if (typeof target.id !== "string") return null
  return {
    surface: value.surface === "terminal_ui" ? "terminal_ui" : "browser",
    device: typeof value.device === "string" ? value.device : null,
    address: typeof value.address === "string" ? value.address : null,
    verified: value.verified === true,
    driving: value.driving === true,
    target: {
      kind: target.kind,
      id: target.id,
      ...(typeof target.agent === "string" ? { agent: target.agent } : {}),
    },
    key: typeof value.key === "string" ? value.key : "",
  }
}

/** The query that goes ahead over exactly the blockers a dialog showed (their
 * keys); the server refuses again when anybody else is in the way by then. */
export function forceConnectedQuery(
  accepted: readonly string[] | null,
  first: boolean,
): string {
  if (accepted === null) return ""
  const keys = accepted.map(encodeURIComponent).join(",")
  return `${first ? "?" : "&"}force_connected=${keys}`
}

/** The query of a close: going ahead over the blockers a dialog showed, and with
 * `forceStop` force-stopping a terminal or tab already closing, whose close
 * without it answers that it is already closing. */
export function closeQuery(accepted: readonly string[] | null, forceStop: boolean): string {
  const query = forceConnectedQuery(accepted, true)
  if (!forceStop) return query
  return `${query}${query === "" ? "?" : "&"}force_stop=true`
}

/** The blockers in the body of an `attached` refusal, or `null` when the body
 * names none. */
export function attachedBlockers(body: unknown): AttachedBlocker[] | null {
  if (!isRecord(body) || !Array.isArray(body.blockers)) return null
  return body.blockers
    .map(blockerFrom)
    .filter((b): b is AttachedBlocker => b !== null)
}

/** Blocker with resolved display labels for sentence rendering. */
export interface AttachedEntry {
  device: string | null
  surface: "browser" | "terminal_ui"
  address: string | null
  verified: boolean
  driving: boolean
  targetKind: "tab" | "terminal"
  /** True when `targetLabel` is the target's id, because nothing names it any more. */
  targetIsId?: boolean
  targetLabel: string
  agentLabel: string | null
}

/** Resolves blocker labels from the spine, falling back to target ids when missing. */
export function attachedEntries(
  blockers: readonly AttachedBlocker[],
  spine: {
    sessions: SessionView[]
    terminals: TerminalView[]
    closing_terminals?: ClosingTerminalView[]
  } | null,
): AttachedEntry[] {
  return blockers.map((blocker) => {
    const { target } = blocker
    const session = target.agent
      ? spine?.sessions.find((s) => s.id === target.agent)
      : undefined
    const label =
      target.kind === "tab"
        ? session && tabProseLabel(session.tabs, target.id, session.closing_tabs)
        : (spine?.terminals.find((t) => t.id === target.id) ??
            closingTerminalOf(spine, target.id))?.label
    return {
      device: deviceLabel(blocker.device),
      surface: blocker.surface,
      address: blocker.address,
      verified: blocker.verified,
      driving: blocker.driving,
      targetKind: target.kind,
      targetIsId: label === undefined,
      targetLabel: label ?? target.id,
      agentLabel: session ? sessionLabel(session) : null,
    }
  })
}

export function attachedLeadProse(): Prose {
  return [
    "Someone was using this until their connection dropped a moment ago, and nobody has taken it over since, so they can still come back to it. Going ahead takes that away:",
  ]
}

export function attachedDrivingLeadProse(): Prose {
  return [
    "Another device is driving this right now, and only the device driving it can change it. Take it over on this device first, then try again:",
  ]
}

/** True only when no blocker is actively driving (all are dropped-connection grace entries). */
export function mayGoAheadOver(blockers: readonly AttachedBlocker[]): boolean {
  return blockers.every((blocker) => !blocker.driving)
}

const TUI_DEVICE_LABEL = "the dux TUI"

/** Formats one blocker entry as prose segments. */
export function attachedEntryProse(entry: AttachedEntry): Prose {
  const out: ProseSegment[] = []
  if (entry.device !== null) out.push(chip(entry.device))
  else if (entry.surface === "terminal_ui") out.push(chip(TUI_DEVICE_LABEL))
  else out.push("a browser")
  let words = ""
  if (entry.address !== null) {
    words += ` at ${entry.address}`
    if (!entry.verified) words += " (unverified)"
  }
  words += entry.driving ? ", typing in " : ", lost its connection while in "
  // A terminal's name says it is a terminal, its id does not; a tab's name is its
  // provider's.
  if (entry.targetKind === "tab") words += "tab "
  else if (entry.targetIsId === true) words += "terminal "
  out.push(words, chip(entry.targetLabel))
  if (entry.agentLabel !== null) out.push(" of agent ", chip(entry.agentLabel))
  return out
}
