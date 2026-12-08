// Immutable per-agent expansion map for folded Changes-pane folders (keyed by `section:path`
// so staged and unstaged expand independently; unchanged transitions return the input map).

import { reuseUnchangedFiles } from "./changedFiles"
import type { ChangesSection } from "./changesWindow"
import type { Notice } from "./notify"
import type { ChangedFileView } from "./types"

export interface FolderNode {
  /** Row fingerprint snapshot when children were last fetched; changes trigger a refetch. */
  signature: string
  /** One level of loaded children, or null until the first fetch settles. */
  children: ChangedFileView[] | null
  /** Initial-load failure shown in place of children. */
  error: Notice | null
  /** Quiet-refresh failure shown on the folder row while existing children stay visible. */
  refreshError: Notice | null
  loading: boolean
}

export type Expansions = ReadonlyMap<string, FolderNode>

export const NO_EXPANSIONS: Expansions = new Map()

export function folderKey(section: ChangesSection, path: string): string {
  return `${section}:${path}`
}

/** True only for folded folders; nested repositories and linked worktrees are not expanded. */
export function isExpandable(file: ChangedFileView): boolean {
  return file.kind === "directory"
}

/** Stable signature of folder-row fields whose change indicates children should be refetched. */
export function folderSignature(row: ChangedFileView): string {
  return [
    row.status,
    row.file_count ?? 0,
    row.fingerprint ?? "",
    row.nested_repositories ?? 0,
    row.linked_worktrees ?? 0,
    row.files_in_bare_repositories ?? 0,
    row.nested_repositories_not_staged ?? 0,
    row.linked_worktrees_not_staged ?? 0,
  ].join("|")
}

function withNode(exp: Expansions, key: string, node: FolderNode): Expansions {
  const next = new Map(exp)
  next.set(key, node)
  return next
}

export function expandFolder(
  exp: Expansions,
  section: ChangesSection,
  row: ChangedFileView,
): Expansions {
  return withNode(exp, folderKey(section, row.path), {
    signature: folderSignature(row),
    children: null,
    error: null,
    refreshError: null,
    loading: true,
  })
}

/** Collapses a folder and forgets its expanded subtree from memory. */
export function collapseFolder(
  exp: Expansions,
  section: ChangesSection,
  path: string,
): Expansions {
  const own = folderKey(section, path)
  const inside = `${own}/`
  let next: Map<string, FolderNode> | null = null
  for (const key of exp.keys()) {
    if (key === own || key.startsWith(inside)) {
      next ??= new Map(exp)
      next.delete(key)
    }
  }
  return next ?? exp
}

/** Applies fetched children for an expanded folder; no-op if collapsed while in flight. */
export function settleFolder(
  exp: Expansions,
  section: ChangesSection,
  path: string,
  children: ChangedFileView[],
): Expansions {
  return settleFolderAndReconcile(exp, section, path, children).next
}

/** Records a fetch failure as `error` before first load, or `refreshError` while keeping existing children. */
export function failFolder(
  exp: Expansions,
  section: ChangesSection,
  path: string,
  message: Notice,
): Expansions {
  const key = folderKey(section, path)
  const node = exp.get(key)
  if (!node) return exp
  return withNode(exp, key, {
    ...node,
    loading: false,
    error: node.children === null ? message : null,
    refreshError: node.children === null ? null : message,
  })
}

export function retryFolder(
  exp: Expansions,
  section: ChangesSection,
  path: string,
): Expansions {
  const key = folderKey(section, path)
  const node = exp.get(key)
  if (!node) return exp
  return withNode(exp, key, { ...node, loading: true, error: null, refreshError: null })
}

/** All loaded descendant rows reachable through expanded folders in `rows` (excludes orphaned expansions). */
export function loadedChildren(
  exp: Expansions,
  section: ChangesSection,
  rows: readonly ChangedFileView[],
): ChangedFileView[] {
  const out: ChangedFileView[] = []
  if (exp.size === 0) return out
  const walk = (level: readonly ChangedFileView[]) => {
    for (const row of level) {
      if (!isExpandable(row)) continue
      const children = exp.get(folderKey(section, row.path))?.children
      if (!children) continue
      out.push(...children)
      walk(children)
    }
  }
  walk(rows)
  return out
}

export interface ReconcileResult {
  next: Expansions
  /** Folders whose signature changed and need a quiet refetch. */
  refetch: { section: ChangesSection; path: string }[]
}

// Walks expanded rows recursively, recording `reached` and queueing moved folders for refetch.
function reconcileAmong(
  next: Map<string, FolderNode>,
  section: ChangesSection,
  rows: readonly ChangedFileView[],
  reached: Set<string>,
  refetch: ReconcileResult["refetch"],
  refetchAll: boolean,
): void {
  for (const row of rows) {
    const key = folderKey(section, row.path)
    const node = next.get(key)
    if (!node) continue
    if (!isExpandable(row)) continue
    reached.add(key)
    const signature = folderSignature(row)
    if (refetchAll || signature !== node.signature) {
      // Clears any prior initial-load error while keeping already-loaded children visible.
      if (signature !== node.signature || !node.loading || node.error !== null) {
        next.set(key, { ...node, signature, loading: true, error: null })
      }
      refetch.push({ section, path: row.path })
      // Keep expanded descendants marked reached until this parent's refetch settles.
      for (const other of next.keys()) {
        if (other.startsWith(`${key}/`)) reached.add(other)
      }
      continue
    }
    if (node.children) reconcileAmong(next, section, node.children, reached, refetch, false)
  }
}

function dropUnreached(
  next: Map<string, FolderNode>,
  reached: Set<string>,
  within: (key: string) => boolean,
): void {
  for (const key of [...next.keys()]) {
    if (within(key) && !reached.has(key)) next.delete(key)
  }
}

function sameExpansions(a: Expansions, b: Map<string, FolderNode>): boolean {
  if (a.size !== b.size) return false
  for (const [key, node] of b) if (a.get(key) !== node) return false
  return true
}

/** Reconciles expansions against a new listing, dropping unreachable folders and
 *  queueing moved folders for refetch (their descendants wait for `settleFolderAndReconcile`). */
export function reconcileExpansions(
  exp: Expansions,
  staged: readonly ChangedFileView[],
  unstaged: readonly ChangedFileView[],
  { refetchAll = false }: { refetchAll?: boolean } = {},
): ReconcileResult {
  if (exp.size === 0) return { next: exp, refetch: [] }
  const next = new Map(exp)
  const reached = new Set<string>()
  const refetch: ReconcileResult["refetch"] = []
  reconcileAmong(next, "staged", staged, reached, refetch, refetchAll)
  reconcileAmong(next, "unstaged", unstaged, reached, refetch, refetchAll)
  dropUnreached(next, reached, () => true)
  return { next: sameExpansions(exp, next) ? exp : next, refetch }
}

/** Settles a folder's fetched children and reconciles its expanded subtree against them,
 *  dropping vanished descendants and queueing moved ones for refetch. */
export function settleFolderAndReconcile(
  exp: Expansions,
  section: ChangesSection,
  path: string,
  children: ChangedFileView[],
  { refetchAll = false }: { refetchAll?: boolean } = {},
): ReconcileResult {
  const key = folderKey(section, path)
  const node = exp.get(key)
  if (!node) return { next: exp, refetch: [] }
  const nextChildren = node.children ? reuseUnchangedFiles(node.children, children) : children
  const next = new Map(exp)
  if (
    nextChildren !== node.children ||
    node.error !== null ||
    node.refreshError !== null ||
    node.loading
  ) {
    next.set(key, {
      ...node,
      children: nextChildren,
      error: null,
      refreshError: null,
      loading: false,
    })
  }
  const reached = new Set<string>([key])
  const refetch: ReconcileResult["refetch"] = []
  reconcileAmong(next, section, nextChildren, reached, refetch, refetchAll)
  dropUnreached(next, reached, (other) => other.startsWith(`${key}/`))
  return { next: sameExpansions(exp, next) ? exp : next, refetch }
}
