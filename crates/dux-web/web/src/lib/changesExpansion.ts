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
import { ReplyError, errorNotice } from "./jsonRequest"
import type { ChangedFileView } from "./types"

interface InflightEntry {
  controller: AbortController
  cascade: boolean
}

const DEFAULT_RETRY_AFTER_SECS = 2
const MAX_UNAVAILABLE_RETRIES = 3

const bySession = new Map<string, Expansions>()
const inflight = new Map<string, InflightEntry>()
const retryTimers = new Map<string, ReturnType<typeof setTimeout>>()
const listeners = new Set<() => void>()
let paneReadErrorHandler: ((sessionId: string, error: ReplyError) => void) | null = null

export function setChangesReadErrorHandler(
  handler: ((sessionId: string, error: ReplyError) => void) | null,
): void {
  paneReadErrorHandler = handler
}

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

function clearRetryTimer(id: string): void {
  const timer = retryTimers.get(id)
  if (timer === undefined) return
  clearTimeout(timer)
  retryTimers.delete(id)
}

function abortRequest(sessionId: string, key: string): void {
  const id = requestKey(sessionId, key)
  clearRetryTimer(id)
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
  for (const [id, timer] of retryTimers) {
    if (id === own || id.startsWith(`${own}/`)) {
      clearTimeout(timer)
      retryTimers.delete(id)
    }
  }
}

function request(
  sessionId: string,
  section: ChangesSection,
  path: string,
  {
    cascade = false,
    ifIdle = false,
    attempt = 0,
  }: { cascade?: boolean; ifIdle?: boolean; attempt?: number } = {},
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
      if (error instanceof ReplyError) {
        if (error.reason === "unavailable" && attempt < MAX_UNAVAILABLE_RETRIES) {
          const secs =
            error.retryAfter !== null && error.retryAfter > 0
              ? error.retryAfter
              : DEFAULT_RETRY_AFTER_SECS
          clearRetryTimer(id)
          retryTimers.set(
            id,
            setTimeout(() => {
              retryTimers.delete(id)
              if (!expansionsFor(sessionId).has(key)) return
              request(sessionId, section, path, { cascade: entry.cascade, attempt: attempt + 1 })
            }, secs * 1000),
          )
          return
        }
        if (
          error.reason === "in-the-way" ||
          (error.reason === "refused" && error.field === null)
        ) {
          paneReadErrorHandler?.(sessionId, error)
        }
      }
      const message = errorNotice(error, "Could not list this folder.")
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
  if (current.size === 0) return
  const { next, refetch } = reconcileExpansions(current, staged, unstaged, { refetchAll })
  for (const key of current.keys()) {
    if (!next.has(key)) abortRequest(sessionId, key)
  }
  publish(sessionId, next)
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
  for (const timer of retryTimers.values()) clearTimeout(timer)
  retryTimers.clear()
  for (const entry of inflight.values()) entry.controller.abort()
  inflight.clear()
  bySession.clear()
  for (const listener of listeners) listener()
}
