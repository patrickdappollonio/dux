// React-free changed-files helpers: git-status parsing, filtering, recaps, and selection/status reconciliation.

import type { ChangedFileView } from "./types"

// Normalized git status shared by the changes pane and editor file tree (`kind` for icon, `label` for aria).
export type FileStatusKind =
  | "modified"
  | "added"
  | "deleted"
  | "renamed"
  | "copied"
  | "conflict"
  | "type-changed"
  | "untracked"
  | "other"

export interface FileStatusMeta {
  kind: FileStatusKind
  label: string
}

export function fileStatusMeta(status: string): FileStatusMeta {
  const code = status.trim().toUpperCase()
  if (code === "?" || code === "??") {
    return { kind: "untracked", label: "Untracked" }
  }
  // Multi-char codes ("MM", "R ", "UU") key off their leading letter.
  switch (code[0]) {
    case "M":
      return { kind: "modified", label: "Modified" }
    case "A":
      return { kind: "added", label: "Added" }
    case "D":
      return { kind: "deleted", label: "Deleted" }
    case "R":
      return { kind: "renamed", label: "Renamed" }
    case "C":
      return { kind: "copied", label: "Copied" }
    case "U":
      return { kind: "conflict", label: "Conflict" }
    case "T":
      return { kind: "type-changed", label: "Type changed" }
    default:
      return { kind: "other", label: "Changed" }
  }
}

export function filterChangedFiles(
  files: ChangedFileView[],
  query: string,
): ChangedFileView[] {
  const needle = query.trim().toLowerCase()
  if (needle === "") return files
  return files.filter((f) => f.path.toLowerCase().includes(needle))
}

// Aggregate recap for a group. Binary and diff-excluded files carry no line counts
// on the wire and are tallied separately from each other and from line sums.
export interface ChangedFilesRecap {
  count: number
  additions: number
  deletions: number
  binaryCount: number
  diffExcludedCount: number
}

// True when a row stands for any folder kind rather than an ordinary file.
export function isFolderRow(file: ChangedFileView): boolean {
  return (
    file.kind === "directory" ||
    file.kind === "nested_repository" ||
    file.kind === "linked_worktree"
  )
}

export function isSymlinkRow(file: ChangedFileView): boolean {
  return file.kind === "symlink"
}

// File count represented by one row (a folded folder counts its contained files; an unread lazy folder counts as 0).
export function changedFileCount(file: ChangedFileView): number {
  return file.kind === "directory" ? (file.file_count ?? 0) : 1
}

// Human count label for folded/nested rows, or null for ordinary files and unread lazy folders; mirrors dux-core's `folder_count_label`.
export function folderCountLabel(file: ChangedFileView): string | null {
  if (file.kind === "nested_repository") return "nested repository"
  if (file.kind === "linked_worktree") return "worktree of this repository"
  if (file.kind !== "directory") return null
  if (file.file_count === undefined) return null
  const count = file.file_count
  const nested = file.nested_repositories ?? 0
  const worktrees = file.linked_worktrees ?? 0
  const parts: string[] = []
  if (count > 0 || nested + worktrees === 0) parts.push(countWords(count, "file", "files"))
  if (nested > 0) parts.push(countWords(nested, "nested repository", "nested repositories"))
  if (worktrees > 0) {
    parts.push(
      countWords(worktrees, "worktree of this repository", "worktrees of this repository"),
    )
  }
  // Staged folders append unstaged nested repos/worktrees after a middle dot (mirrors dux-core's `folder_contents_words`).
  const notStaged: string[] = []
  const nestedLeft = file.nested_repositories_not_staged ?? 0
  const worktreesLeft = file.linked_worktrees_not_staged ?? 0
  if (nestedLeft > 0) {
    notStaged.push(countWords(nestedLeft, "nested repository", "nested repositories"))
  }
  if (worktreesLeft > 0) {
    notStaged.push(
      countWords(worktreesLeft, "worktree of this repository", "worktrees of this repository"),
    )
  }
  const held = joinWords(parts)
  return notStaged.length > 0 ? `${held} \u00b7 ${joinWords(notStaged)} not staged` : held
}

// Joins parts as "a", "a and b", or "a, b and c" (mirrors dux-core's `join_words`).
export function joinWords(parts: readonly string[]): string {
  if (parts.length <= 1) return parts[0] ?? ""
  return `${parts.slice(0, -1).join(", ")} and ${parts[parts.length - 1]}`
}

// Count with singular/plural noun, grouped by thousands.
export function countWords(count: number, one: string, many: string): string {
  return `${count.toLocaleString("en-US")} ${count === 1 ? one : many}`
}

// Number of non-folder entries directly inside a loaded plain folder.
export function plainFolderDirectFileCount(children: readonly ChangedFileView[]): number {
  let files = 0
  for (const child of children) {
    if (!isFolderRow(child)) files += 1
  }
  return files
}

// Human count label for a plain folder's direct loaded files once opened (matches the git pane's wording).
export function plainFolderChildrenLabel(children: readonly ChangedFileView[]): string {
  return countWords(plainFolderDirectFileCount(children), "file", "files")
}

// False for linked worktrees (managed by the worktree manager) and git folders holding
// only repositories (nothing to delete), matching server and TUI refusals.
export function discardActsOn(file: ChangedFileView): boolean {
  if (file.kind === "linked_worktree") return false
  if (file.kind === "directory") return file.file_count === undefined || deletableFileCount(file) > 0
  return true
}

// False for linked worktrees and folders with zero stageable files (folders leave
// nested repos out), matching server refusals.
export function stageActsOn(file: ChangedFileView): boolean {
  if (file.kind === "linked_worktree") return false
  if (file.kind === "directory") return (file.file_count ?? 0) > 0
  return true
}

// Matches server and TUI wording distinguishing nested repositories from linked worktrees.
export function onlyRepositoriesWords(file: ChangedFileView): string {
  // Bare repositories kept by delete count as nested repositories here.
  const repositories =
    (file.nested_repositories ?? 0) + (file.bare_repositories?.length ?? 0) > 0
  const worktrees = (file.linked_worktrees ?? 0) > 0
  if (worktrees && !repositories) return "only worktrees of this repository"
  if (worktrees && repositories) {
    return "only repositories of their own and worktrees of this repository"
  }
  return "only repositories of their own"
}

// Callers pass the visible (filtered) list so the recap matches the rows on screen.
export function summarizeChangedFiles(
  files: ChangedFileView[],
): ChangedFilesRecap {
  const recap: ChangedFilesRecap = {
    count: files.reduce((sum, file) => sum + changedFileCount(file), 0),
    additions: 0,
    deletions: 0,
    binaryCount: 0,
    diffExcludedCount: 0,
  }
  for (const file of files) {
    if (file.binary) {
      recap.binaryCount += 1
      continue
    }
    if (file.diff_excluded) {
      recap.diffExcludedCount += 1
      continue
    }
    recap.additions += file.additions
    recap.deletions += file.deletions
  }
  return recap
}

// Abbreviates line counts >= 1000 in "k" with one truncated (not rounded) decimal, no "M" tier.
// Mirrors the TUI's `format_recap_count` (`crates/dux-tui/src/app/render.rs`).
export function formatRecapCount(n: number): string {
  if (n < 1000) return String(n)
  const thousands = Math.floor(n / 1000)
  const tenths = Math.floor((n % 1000) / 100)
  return tenths === 0 ? `${thousands}k` : `${thousands}.${tenths}k`
}

export function mergeChangedFilesRecaps(
  a: ChangedFilesRecap,
  b: ChangedFilesRecap,
): ChangedFilesRecap {
  return {
    count: a.count + b.count,
    additions: a.additions + b.additions,
    deletions: a.deletions + b.deletions,
    binaryCount: a.binaryCount + b.binaryCount,
    diffExcludedCount: a.diffExcludedCount + b.diffExcludedCount,
  }
}

// Exhaustive key list for `ChangedFileView`; a new wire field fails type-checking until added.
export const CHANGED_FILE_FIELDS = {
  status: true,
  path: true,
  additions: true,
  deletions: true,
  stamp: true,
  binary: true,
  diff_excluded: true,
  renamed_from: true,
  kind: true,
  file_count: true,
  nested_repositories: true,
  linked_worktrees: true,
  fingerprint: true,
  nested_repositories_not_staged: true,
  linked_worktrees_not_staged: true,
  bare_repositories: true,
  files_in_bare_repositories: true,
  repositories_inside: true,
  non_utf8_name: true,
} as const satisfies Record<keyof ChangedFileView, true>

const FIELD_KEYS = Object.keys(CHANGED_FILE_FIELDS) as (keyof ChangedFileView)[]

function sameChangedFile(a: ChangedFileView, b: ChangedFileView): boolean {
  return FIELD_KEYS.every((key) => sameField(a[key], b[key]))
}

// Array fields arrive fresh on every fetch, so compare element-by-element.
function sameField(a: unknown, b: unknown): boolean {
  if (Array.isArray(a) && Array.isArray(b)) {
    return a.length === b.length && a.every((item, index) => item === b[index])
  }
  return a === b
}

// Count of files a folder delete would remove (excludes files inside preserved bare repos).
export function deletableFileCount(file: ChangedFileView): number {
  if (file.kind !== "directory") return changedFileCount(file)
  return Math.max(0, (file.file_count ?? 0) - (file.files_in_bare_repositories ?? 0))
}

// Preserves object identity for unchanged files (and the array itself when nothing changed)
// so downstream reference-memoized rows avoid unnecessary re-renders.
export function reuseUnchangedFiles(
  previous: ChangedFileView[],
  next: ChangedFileView[],
): ChangedFileView[] {
  if (previous === next) return previous
  if (
    previous.length === next.length &&
    next.every((file, index) => sameChangedFile(previous[index]!, file))
  ) {
    return previous
  }
  if (previous.length === 0) return next
  const byPath = new Map(previous.map((file) => [file.path, file]))
  return next.map((file) => {
    const old = byPath.get(file.path)
    return old && sameChangedFile(old, file) ? old : file
  })
}

// Checked paths per section (kept separate because staged and unstaged carry opposite verbs).
export interface ChangedFileSelection {
  staged: Set<string>
  unstaged: Set<string>
}

// Drops checked paths no longer in their section; returns unchanged sets/object by reference
// for memoization and skips indexing `slice` when a section's selection is empty.
export function reconcileSelection(
  prev: ChangedFileSelection,
  slice: { staged: ChangedFileView[]; unstaged: ChangedFileView[] },
): ChangedFileSelection {
  const survivors = (checked: Set<string>, files: ChangedFileView[]) => {
    if (checked.size === 0) return checked
    const live = new Set(files.map((f) => f.path))
    for (const path of checked) {
      if (!live.has(path)) {
        return new Set([...checked].filter((kept) => live.has(kept)))
      }
    }
    return checked
  }
  const staged = survivors(prev.staged, slice.staged)
  const unstaged = survivors(prev.unstaged, slice.unstaged)
  if (staged === prev.staged && unstaged === prev.unstaged) return prev
  return { staged, unstaged }
}

// Lookup for a path's raw git status code (satisfied directly by a Map when nothing is folded).
export interface StatusLookup {
  get(path: string): string | undefined
}

// Resolves git status from priority-ordered `lists` (exact match, else nearest folded folder, excluding `repositories_inside`).
// Known gap: ignored files inside a folded folder inherit the folder's status because neither endpoint reports ignores.
export function changedStatusLookup(
  lists: readonly (readonly Pick<
    ChangedFileView,
    "path" | "status" | "kind" | "repositories_inside"
  >[])[],
): StatusLookup {
  const exact = new Map<string, string>()
  const folders = new Map<string, string>()
  const repositories = new Set<string>()
  for (const list of lists) {
    for (const file of list) {
      if (!exact.has(file.path)) exact.set(file.path, file.status)
      if (file.kind === "directory" && !folders.has(file.path)) {
        folders.set(file.path, file.status)
      }
      for (const repository of file.repositories_inside ?? []) repositories.add(repository)
    }
  }
  return {
    get(path: string): string | undefined {
      const own = exact.get(path)
      if (own !== undefined || folders.size === 0) return own
      if (repositories.has(path)) return undefined
      for (let cut = path.lastIndexOf("/"); cut > 0; cut = path.lastIndexOf("/", cut - 1)) {
        const above = path.slice(0, cut)
        // Inside a repository counted in a folder: not a change of this one.
        if (repositories.has(above)) return undefined
        const status = folders.get(above)
        if (status !== undefined) return status
      }
      return undefined
    },
  }
}

// Drops paths already covered by a selected ancestor folder so actions do not act twice.
export function uncoveredPaths(paths: Iterable<string>): string[] {
  const all = new Set(paths)
  const out: string[] = []
  for (const path of all) {
    let covered = false
    for (let cut = path.lastIndexOf("/"); cut > 0; cut = path.lastIndexOf("/", cut - 1)) {
      if (all.has(path.slice(0, cut))) {
        covered = true
        break
      }
    }
    if (!covered) out.push(path)
  }
  return out
}

export function groupDigits(count: number): string {
  return count.toLocaleString("en-US")
}

// Splits checked paths into `acting` (deduplicated via `uncoveredPaths`) and `idle` (`!acts(row)`).
// Idle folders do not cover checked children, and paths absent from `rows` default to acting.
export function actingPaths(
  paths: Iterable<string>,
  rows: readonly ChangedFileView[],
  acts: (file: ChangedFileView) => boolean,
): { acting: string[]; idle: string[] } {
  const byPath = new Map(rows.map((row) => [row.path, row]))
  const acting: string[] = []
  const idle: string[] = []
  for (const path of paths) {
    const row = byPath.get(path)
    if (row !== undefined && !acts(row)) idle.push(path)
    else acting.push(path)
  }
  return { acting: uncoveredPaths(acting), idle }
}
