// Pure helpers for the file tree's file-management flows. The server remains the authority on
// containment; validation here is UX only, rejecting a bad name before a round trip.

import { prose, quotedChip, type Prose } from "@/lib/prose"

export type CreateContext =
  | { kind: "file"; path: string }
  | { kind: "dir"; path: string }
  | { kind: "root" }

export function targetDirForCreate(ctx: CreateContext): string {
  switch (ctx.kind) {
    case "file":
      return parentDir(ctx.path)
    case "dir":
      return ctx.path
    case "root":
      return ""
  }
}

export function parentDir(path: string): string {
  const idx = path.lastIndexOf("/")
  return idx === -1 ? "" : path.slice(0, idx)
}

export function joinName(dir: string, name: string): string {
  return dir === "" ? name : `${dir}/${name}`
}

export function renameTarget(from: string, newName: string): string {
  return joinName(parentDir(from), newName)
}

export function moveTarget(from: string, destDir: string): string {
  return joinName(destDir, basename(from))
}

export function isAtOrUnder(path: string, ancestor: string): boolean {
  return path === ancestor || path.startsWith(`${ancestor}/`)
}

export function basename(path: string): string {
  const idx = path.lastIndexOf("/")
  return idx === -1 ? path : path.slice(idx + 1)
}

// UX pre-check only; the server enforces containment and rejects occupied destinations.
export function validateMove(
  from: string,
  destDir: string,
): { ok: true } | { ok: false; error: string } {
  if (destDir === parentDir(from)) {
    return { ok: false, error: "This is already the folder it is in." }
  }
  // Match on a segment boundary so sibling prefixes like "src-old" are not treated as descendants.
  if (destDir === from || destDir.startsWith(`${from}/`)) {
    return { ok: false, error: "A folder cannot be moved inside itself." }
  }
  return { ok: true }
}

// eslint-disable-next-line no-control-regex
const CONTROL_CHAR_RE = /[\x00-\x1f\x7f]/

export function validateEntryName(
  name: string,
): { ok: true } | { ok: false; error: Prose } {
  if (name.trim().length === 0) {
    return { ok: false, error: ["Name cannot be empty."] }
  }
  if (name.includes("/") || name.includes("\\")) {
    return { ok: false, error: ["Name cannot contain a slash."] }
  }
  if (name === "." || name === "..") {
    return { ok: false, error: prose`${quotedChip(name)} is not a valid name.` }
  }
  if (CONTROL_CHAR_RE.test(name)) {
    return { ok: false, error: ["Name cannot contain control characters."] }
  }
  if (name.toLowerCase() === ".git") {
    return { ok: false, error: prose`${quotedChip(name)} is reserved.` }
  }
  return { ok: true }
}
