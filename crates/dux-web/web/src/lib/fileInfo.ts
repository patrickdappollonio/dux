// Pure, React-free formatters for the editor's read-only file-info panel. The
// shapes mirror `dux_core::worktree_file::WorktreeEntryInfo`.

import { fileStatusMeta } from "@/lib/changedFiles"
import { formatRegularCount } from "@/lib/formatRegularCount"

// Mirrors Rust `GitStatusView`; kept distinct because `git status` omits ignored
// paths and nested repos, which would otherwise read as unmodified.
export type GitStatusView =
  | { state: "not_a_repository" }
  | { state: "other_repository" }
  | { state: "not_applicable" }
  | { state: "ignored" }
  | { state: "clean" }
  | { state: "changed"; staged: string | null; unstaged: string | null }

export type EntryKind = "file" | "dir" | "symlink" | "other"

export interface WorktreeEntryInfo {
  path: string
  kind: EntryKind
  /** Null for directories. */
  size: number | null
  /** RFC 3339, UTC, or null when the filesystem reports no mtime. */
  modified: string | null
  /** Octal permission bits without a leading zero, e.g. "644". */
  mode: string
  /** The same bits as `ls -l` prints them, e.g. "rw-r--r--". */
  permissions: string
  /** A symlink's target as stored on disk (not resolved). */
  symlink_target: string | null
  /** Symlink target's mtime and size when stat'd; unused by the panel, read by
   * `stampFromInfo` so freshness checks compare target against target. */
  target_modified?: string | null
  target_size?: number | null
  git: GitStatusView
}

// One line of the panel's Git row. `status` is the raw porcelain code when there
// is one, so the shared `FileStatusIcon` renders it as every other surface does.
export interface GitStatusRow {
  label: string
  status?: string
}

const KIB = 1024
const UNITS = ["KiB", "MiB", "GiB", "TiB"] as const

export function formatBytes(bytes: number | null): string {
  if (bytes === null) return "-"
  if (bytes < KIB) return formatRegularCount(bytes, "byte")
  let value = bytes / KIB
  let unit: string = UNITS[0]
  for (let i = 1; i < UNITS.length && value >= KIB; i += 1) {
    value /= KIB
    unit = UNITS[i]
  }
  return `${value.toFixed(1)} ${unit} (${bytes.toLocaleString("en-US")} bytes)`
}

// Formats in the viewer's timezone, passing unparseable timestamps through verbatim.
export function formatModified(iso: string | null): string {
  if (iso === null) return "Unknown"
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return iso
  return d.toLocaleString()
}

function codeLabel(code: string, staged: boolean): string {
  const meta = fileStatusMeta(code)
  // Untracked and conflicted files have no staged/unstaged distinction.
  if (meta.kind === "untracked" || meta.kind === "conflict") return meta.label
  return staged ? `${meta.label}, staged` : `${meta.label}, not staged`
}

export function gitStatusRows(git: GitStatusView): GitStatusRow[] {
  switch (git.state) {
    case "not_a_repository":
      return [{ label: "Not a git repository" }]
    case "other_repository":
      return [
        { label: "In a different git repository (a nested repo or submodule)" },
      ]
    case "not_applicable":
      return [{ label: "Not tracked: git tracks files, not folders" }]
    case "ignored":
      return [{ label: "Ignored by git" }]
    case "clean":
      return [{ label: "Unmodified" }]
    case "changed": {
      const rows: GitStatusRow[] = []
      if (git.staged !== null) {
        rows.push({ label: codeLabel(git.staged, true), status: git.staged })
      }
      if (git.unstaged !== null) {
        rows.push({ label: codeLabel(git.unstaged, false), status: git.unstaged })
      }
      // Defensive fallback if neither staged nor unstaged is set.
      return rows.length > 0 ? rows : [{ label: "Unmodified" }]
    }
  }
}

export function entryKindLabel(kind: EntryKind): string {
  switch (kind) {
    case "file":
      return "File"
    case "dir":
      return "Folder"
    case "symlink":
      return "Symbolic link"
    case "other":
      return "Special file"
  }
}
