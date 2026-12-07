// Page-lifetime store for expanded Changes-pane folders per agent, kept outside React and the app store
// so expansions survive unmounts without re-rendering unrelated UI; owns one in-flight fetch per folder.

import { useSyncExternalStore } from "react"

import { ChangesFetchAborted, fetchFolderChildren } from "./changesApi"
import { plainFolderChildrenLabel, plainFolderDirectFileCount } from "./changedFiles"
import {
  NO_EXPANSIONS,
  collapseFolder,
  expandFolder,
  failFolder,
  folderKey,
  folderSignature,
  reconcileExpansions,
  retryFolder,
  settleFolderAndReconcile,
  type Expansions,
} from "./changesTree"
import type { ChangesSection } from "./changesWindow"
import type { ChangedFileView } from "./types"

export interface OpenedFolderSummary {
  signature: string
  fileCount: number
  countLabel: string
  additions: number
}

interface InflightEntry {
  controller: AbortController
  cascade: boolean
}

const bySession = new Map<string, Expansions>()
const openedSummaries = new Map<string, OpenedFolderSummary>()
const inflight = new Map<string, InflightEntry>()
const listeners = new Set<() => void>()

const requestKey = (sessionId: string, key: string) => `${sessionId}|${key}`

export function openedFolderSummary(
  sessionId: string,
  section: ChangesSection,
  row: ChangedFileView,
): OpenedFolderSummary | null {
  const entry = openedSummaries.get(requestKey(sessionId, folderKey(section, row.path)))
  if (!entry || entry.signature !== folderSignature(row)) return null
  return entry
}

function recordOpenedSummary(
  sessionId: string,
  section: ChangesSection,
  path: string,
  signature: string,
  children: readonly ChangedFileView[],
): void {
  const additions = children.reduce(
    (sum, child) => (child.binary || child.diff_excluded ? sum : sum + child.additions),
    0,
  )
  openedSummaries.set(requestKey(sessionId, folderKey(section, path)), {
    signature,
    fileCount: plainFolderDirectFileCount(children),
    countLabel: plainFolderChildrenLabel(children),
    additions,
  })
}

function folderExistsInTree(
  section: ChangesSection,
  path: string,
  topLevel: readonly ChangedFileView[],
  expansions: Expansions,
): boolean {
  const segments = path.split("/")
  let rows: readonly ChangedFileView[] = topLevel
  let prefix = ""
  for (let i = 0; i < segments.length; i++) {
    prefix = i === 0 ? segments[i]! : `${prefix}/${segments[i]!}`
    const row = rows.find((item) => item.kind === "directory" && item.path === prefix)
    if (!row) return false
    if (i === segments.length - 1) return true
    const node = expansions.get(folderKey(section, prefix))
    if (!node || node.children === null) return true
    rows = node.children
  }
  return false
}

function pruneOpenedSummaries(
  sessionId: string,
  staged: readonly ChangedFileView[],
  unstaged: readonly ChangedFileView[],
  expansions: Expansions,
): boolean {
  const prefix = `${sessionId}|`
  let pruned = false
  for (const key of [...openedSummaries.keys()]) {
    if (!key.startsWith(prefix)) continue
    const rest = key.slice(prefix.length)
    const cut = rest.indexOf(":")
    if (cut < 0) continue
    const section = rest.slice(0, cut) as ChangesSection
    const path = rest.slice(cut + 1)
    const topLevel = section === "staged" ? staged : unstaged
    if (!folderExistsInTree(section, path, topLevel, expansions)) {
      openedSummaries.delete(key)
      pruned = true
    }
  }
  return pruned
}

function pruneChildSummaries(
  sessionId: string,
  section: ChangesSection,
  parentPath: string,
  children: readonly ChangedFileView[],
): void {
  const childDirs = new Set(
    children.filter((item) => item.kind === "directory").map((item) => item.path),
  )
  const prefix = `${requestKey(sessionId, folderKey(section, parentPath))}/`
  for (const key of [...openedSummaries.keys()]) {
    if (!key.startsWith(prefix)) continue
    const tail = key.slice(prefix.length)
    const slash = tail.indexOf("/")
    const directChild =
      slash < 0 ? `${parentPath}/${tail}` : `${parentPath}/${tail.slice(0, slash)}`
    if (!childDirs.has(directChild)) openedSummaries.delete(key)
  }
}

export function expansionsFor(sessionId: string): Expansions {
  return bySession.get(sessionId) ?? NO_EXPANSIONS
}

function publish(sessionId: string, next: Expansions): void {
  if (next === expansionsFor(sessionId)) return
  if (next.size === 0) bySession.delete(sessionId)
  else bySession.set(sessionId, next)
  for (const listener of listeners) listener()
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => listeners.delete(listener)
}

// Docs-site SSR has no page lifetime, so always return empty expansions to match initial hydration.
function serverSnapshot(): Expansions {
  return NO_EXPANSIONS
}

export function useExpansions(sessionId: string): Expansions {
  return useSyncExternalStore(
    subscribe,
    () => expansionsFor(sessionId),
    serverSnapshot,
  )
}

function abortRequest(sessionId: string, key: string): void {
  const id = requestKey(sessionId, key)
  inflight.get(id)?.controller.abort()
  inflight.delete(id)
}

function abortSubtree(sessionId: string, section: ChangesSection, path: string): void {
  const own = requestKey(sessionId, folderKey(section, path))
  for (const [id, entry] of inflight) {
    if (id === own || id.startsWith(`${own}/`)) {
      entry.controller.abort()
      inflight.delete(id)
    }
  }
}

function request(
  sessionId: string,
  section: ChangesSection,
  path: string,
  { cascade = false, ifIdle = false }: { cascade?: boolean; ifIdle?: boolean } = {},
): void {
  const key = folderKey(section, path)
  const id = requestKey(sessionId, key)
  const existing = inflight.get(id)
  if (ifIdle && existing) {
    if (cascade) existing.cascade = true
    return
  }
  abortRequest(sessionId, key)
  const entry: InflightEntry = { controller: new AbortController(), cascade }
  inflight.set(id, entry)
  fetchFolderChildren(sessionId, path, section, entry.controller.signal).then(
    (answer) => {
      if (inflight.get(id) !== entry) return
      inflight.delete(id)
      const current = expansionsFor(sessionId)
      const node = current.get(key)
      if (node) recordOpenedSummary(sessionId, section, path, node.signature, answer.children)
      pruneChildSummaries(sessionId, section, path, answer.children)
      const { next, refetch } = settleFolderAndReconcile(
        current,
        section,
        path,
        answer.children,
        { refetchAll: entry.cascade },
      )
      for (const k of current.keys()) {
        if (!next.has(k)) abortRequest(sessionId, k)
      }
      publish(sessionId, next)
      for (const moved of refetch) {
        const movedKey = folderKey(moved.section, moved.path)
        const sameSignature =
          current.get(movedKey)?.signature === next.get(movedKey)?.signature
        request(sessionId, moved.section, moved.path, {
          cascade: entry.cascade,
          ifIdle: sameSignature,
        })
      }
    },
    (error: unknown) => {
      if (error instanceof ChangesFetchAborted || inflight.get(id) !== entry) return
      inflight.delete(id)
      const message = error instanceof Error ? error.message : "Could not list this folder."
      publish(sessionId, failFolder(expansionsFor(sessionId), section, path, message))
    },
  )
}

export function toggleFolder(
  sessionId: string,
  section: ChangesSection,
  row: ChangedFileView,
): void {
  const current = expansionsFor(sessionId)
  if (current.has(folderKey(section, row.path))) {
    abortSubtree(sessionId, section, row.path)
    publish(sessionId, collapseFolder(current, section, row.path))
    return
  }
  publish(sessionId, expandFolder(current, section, row))
  request(sessionId, section, row.path)
}

export function retryFolderChildren(
  sessionId: string,
  section: ChangesSection,
  path: string,
): void {
  publish(sessionId, retryFolder(expansionsFor(sessionId), section, path))
  request(sessionId, section, path)
}

/** Reconciles expanded folders against a new listing, aborting dropped fetches and quietly refetching moved folders. */
export function reconcileFolders(
  sessionId: string,
  staged: readonly ChangedFileView[],
  unstaged: readonly ChangedFileView[],
  { refetchAll = false }: { refetchAll?: boolean } = {},
): void {
  const current = expansionsFor(sessionId)
  if (current.size === 0) {
    if (pruneOpenedSummaries(sessionId, staged, unstaged, current)) {
      for (const listener of listeners) listener()
    }
    return
  }
  const { next, refetch } = reconcileExpansions(current, staged, unstaged, { refetchAll })
  const pruned = pruneOpenedSummaries(sessionId, staged, unstaged, next)
  for (const key of current.keys()) {
    if (!next.has(key)) abortRequest(sessionId, key)
  }
  const changed = next !== current
  publish(sessionId, next)
  if (!changed && pruned) {
    for (const listener of listeners) listener()
  }
  for (const { section, path } of refetch) {
    const movedKey = folderKey(section, path)
    const sameSignature =
      current.get(movedKey)?.signature === next.get(movedKey)?.signature
    request(sessionId, section, path, { cascade: refetchAll, ifIdle: sameSignature })
  }
}

/** Refetches every expanded parent folder of `paths` so deletes inside nested folders appear immediately. */
export function refreshExpandedParents(
  sessionId: string,
  section: ChangesSection,
  paths: readonly string[],
): void {
  const current = expansionsFor(sessionId)
  if (current.size === 0) return
  const parents = new Set<string>()
  for (const path of paths) {
    const cut = path.lastIndexOf("/")
    if (cut > 0) {
      const parent = path.slice(0, cut)
      if (current.has(folderKey(section, parent))) parents.add(parent)
    }
  }
  for (const dir of parents) request(sessionId, section, dir)
}

function hasExpandedAncestor(
  current: Expansions,
  section: ChangesSection,
  path: string,
): boolean {
  for (let cut = path.lastIndexOf("/"); cut > 0; cut = path.lastIndexOf("/", cut - 1)) {
    if (current.has(folderKey(section, path.slice(0, cut)))) return true
  }
  return false
}

/** Quietly refetches every currently expanded folder top-down, cascading into open descendants. */
export function refreshAllExpandedFolders(sessionId: string): void {
  const current = expansionsFor(sessionId)
  if (current.size === 0) return
  for (const key of current.keys()) {
    const cut = key.indexOf(":")
    if (cut < 0) continue
    const section = key.slice(0, cut) as ChangesSection
    const path = key.slice(cut + 1)
    if (hasExpandedAncestor(current, section, path)) continue
    request(sessionId, section, path, { cascade: true, ifIdle: true })
  }
}

export function resetExpansionsForTests(): void {
  for (const entry of inflight.values()) entry.controller.abort()
  inflight.clear()
  bySession.clear()
  openedSummaries.clear()
  for (const listener of listeners) listener()
}
