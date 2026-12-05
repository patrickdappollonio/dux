// Exhaustive terminal-ownership helpers; ownership is fixed at spawn and every
// helper ends in `assertNever` so adding a variant fails to compile.

import { assertNever } from "@/lib/assertNever"

// Server wire spelling on `TerminalView.owner` (snake_case).
export type TerminalOwnerWire =
  | { kind: "session"; session_id: string }
  | { kind: "project"; project_id: string }
  // `cwd_label` is the server-formatted start directory with home collapsed to `~`.
  | { kind: "standalone"; cwd_label: string }

// Client-side owner reference used by the store, router, and URL builders.
export type TerminalOwnerRef =
  | { kind: "session"; sessionId: string }
  | { kind: "project"; projectId: string }
  | { kind: "standalone" }

export function ownerRefFromWire(owner: TerminalOwnerWire): TerminalOwnerRef {
  switch (owner.kind) {
    case "session":
      return { kind: "session", sessionId: owner.session_id }
    case "project":
      return { kind: "project", projectId: owner.project_id }
    case "standalone":
      return { kind: "standalone" }
    default:
      return assertNever(owner)
  }
}

// Exhaustive per-kind dispatch table so callers get a compile error when a new
// owner variant is added.
export type OwnerMatch<T> = {
  [K in TerminalOwnerRef["kind"]]: (
    owner: Extract<TerminalOwnerRef, { kind: K }>,
  ) => T
}

export function matchOwner<T>(owner: TerminalOwnerRef, on: OwnerMatch<T>): T {
  switch (owner.kind) {
    case "session":
      return on.session(owner)
    case "project":
      return on.project(owner)
    case "standalone":
      return on.standalone(owner)
    default:
      return assertNever(owner)
  }
}

export type WireOwnerMatch<T> = {
  [K in TerminalOwnerWire["kind"]]: (
    owner: Extract<TerminalOwnerWire, { kind: K }>,
  ) => T
}

export function matchWireOwner<T>(
  owner: TerminalOwnerWire,
  on: WireOwnerMatch<T>,
): T {
  switch (owner.kind) {
    case "session":
      return on.session(owner)
    case "project":
      return on.project(owner)
    case "standalone":
      return on.standalone(owner)
    default:
      return assertNever(owner)
  }
}

// Deliberately lossy: collapses all non-session owners to `null` (prefer `matchOwner` otherwise).
export function ownerSessionId(owner: TerminalOwnerRef): string | null {
  switch (owner.kind) {
    case "session":
      return owner.sessionId
    case "project":
    case "standalone":
      return null
    default:
      return assertNever(owner)
  }
}

// Deliberately lossy: collapses all non-project owners to `null` (prefer `matchOwner` otherwise).
export function ownerProjectId(owner: TerminalOwnerRef): string | null {
  switch (owner.kind) {
    case "session":
      return null
    case "standalone":
      return null
    case "project":
      return owner.projectId
    default:
      return assertNever(owner)
  }
}

export function sameOwner(
  wire: TerminalOwnerWire,
  ref: TerminalOwnerRef,
): boolean {
  switch (wire.kind) {
    case "session":
      return ref.kind === "session" && ref.sessionId === wire.session_id
    case "project":
      return ref.kind === "project" && ref.projectId === wire.project_id
    // All standalone terminals share one owner and are siblings for title disambiguation.
    case "standalone":
      return ref.kind === "standalone"
    default:
      return assertNever(wire)
  }
}

export function sameWireOwner(
  a: TerminalOwnerWire,
  b: TerminalOwnerWire,
): boolean {
  switch (a.kind) {
    case "session":
      return b.kind === "session" && a.session_id === b.session_id
    case "project":
      return b.kind === "project" && a.project_id === b.project_id
    case "standalone":
      return b.kind === "standalone"
    default:
      return assertNever(a)
  }
}

// Stable Map key; the `kind` prefix prevents session/project id collisions.
export function ownerKey(owner: TerminalOwnerWire): string {
  switch (owner.kind) {
    case "session":
      return `session:${owner.session_id}`
    case "project":
      return `project:${owner.project_id}`
    case "standalone":
      return "standalone"
    default:
      return assertNever(owner)
  }
}
