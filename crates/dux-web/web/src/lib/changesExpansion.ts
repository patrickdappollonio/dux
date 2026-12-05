// Page-lifetime store for expanded Changes-pane folders per agent, kept outside React and the app store
// so expansions survive unmounts without re-rendering unrelated UI; owns one in-flight fetch per folder.

import { useSyncExternalStore } from "react"

import { ChangesFetchAborted, fetchFolderChildren } from "./changesApi"
import {
  NO_EXPANSIONS,
  collapseFolder,
  expandFolder,
  failFolder,
  folderKey,
  reconcileExpansions,
  retryFolder,
  settleFolderAndReconcile,
  type Expansions,
} from "./changesTree"
import type { ChangesSection } from "./changesWindow"
import type { ChangedFileView } from "./types"

const bySession = new Map<string, Expansions>()
const inflight = new Map<string, AbortController>()
const listeners = new Set<() => void>()

const requestKey = (sessionId: string, key: string) => `${sessionId}|${key}`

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
  inflight.get(id)?.abort()
  inflight.delete(id)
}

function abortSubtree(sessionId: string, section: ChangesSection, path: string): void {
  const own = requestKey(sessionId, folderKey(section, path))
  for (const [id, controller] of inflight) {
    if (id === own || id.startsWith(`${own}/`)) {
      controller.abort()
      inflight.delete(id)
    }
  }
}

function request(sessionId: string, section: ChangesSection, path: string): void {
  const key = folderKey(section, path)
  abortRequest(sessionId, key)
  const controller = new AbortController()
  const id = requestKey(sessionId, key)
  inflight.set(id, controller)
  fetchFolderChildren(sessionId, path, section, controller.signal).then(
    (answer) => {
      if (inflight.get(id) !== controller) return
      inflight.delete(id)
      const current = expansionsFor(sessionId)
      const { next, refetch } = settleFolderAndReconcile(
        current,
        section,
        path,
        answer.children,
      )
      for (const key of current.keys()) {
        if (!next.has(key)) abortRequest(sessionId, key)
      }
      publish(sessionId, next)
      for (const moved of refetch) request(sessionId, moved.section, moved.path)
    },
    (error: unknown) => {
      if (error instanceof ChangesFetchAborted || inflight.get(id) !== controller) return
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
): void {
  const current = expansionsFor(sessionId)
  if (current.size === 0) return
  const { next, refetch } = reconcileExpansions(current, staged, unstaged)
  for (const key of current.keys()) {
    if (!next.has(key)) abortRequest(sessionId, key)
  }
  publish(sessionId, next)
  for (const { section, path } of refetch) request(sessionId, section, path)
}

export function resetExpansionsForTests(): void {
  for (const controller of inflight.values()) controller.abort()
  inflight.clear()
  bySession.clear()
  for (const listener of listeners) listener()
}
