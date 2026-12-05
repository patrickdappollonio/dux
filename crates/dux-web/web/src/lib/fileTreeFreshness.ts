// Plans which cached tree dirs to refetch when the changed-files broadcast shifts.

import type { ChangesSliceView } from "@/lib/editorBuffers"
import type { DirEntry } from "@/lib/fileTree"

// Separates a folded folder's path from its counts; NUL cannot appear in git paths.
const FOLDER_COUNT_MARK = "\u0000"

// Sorted changed paths (both ends of renames). Folded folders include entry counts
// to detect listing changes, omitting `fingerprint` (content edits belong to `changeSignalFor`).
export function changedPathsFrom(slice: ChangesSliceView | null): string[] {
  if (!slice) return []
  const paths = new Set<string>()
  for (const f of [...slice.unstaged, ...slice.staged]) {
    if (f.kind) {
      paths.add(
        `${f.path}/${FOLDER_COUNT_MARK}${f.file_count ?? 0}:${f.nested_repositories ?? 0}:${
          f.linked_worktrees ?? 0
        }`,
      )
    } else {
      paths.add(f.path)
    }
    if (f.renamed_from) paths.add(f.renamed_from)
  }
  return [...paths].sort()
}

function folderOfKey(key: string): string | null {
  const mark = key.indexOf(FOLDER_COUNT_MARK)
  if (mark === -1) return null
  return key.slice(0, mark).replace(/\/$/, "")
}

function parentDirOf(path: string): string {
  const trimmed = path.endsWith("/") ? path.slice(0, -1) : path
  const cut = trimmed.lastIndexOf("/")
  return cut === -1 ? "" : trimmed.slice(0, cut)
}

// Walks up to the deepest loaded ancestor (new folders have no loaded listing of their own).
function nearestLoadedDir(
  dir: string,
  loadedDirs: ReadonlySet<string>,
): string | null {
  let current = dir
  for (;;) {
    if (loadedDirs.has(current)) return current
    if (current === "") return null
    const cut = current.lastIndexOf("/")
    current = cut === -1 ? "" : current.slice(0, cut)
  }
}

// Loaded dirs whose listings may have gained or lost entries (ignores paths present
// in both slices). A null `previousPaths` is the initial baseline and refetches nothing.
export function dirsToRefetch(
  previousPaths: readonly string[] | null,
  nextPaths: readonly string[],
  loadedDirs: ReadonlySet<string>,
): string[] {
  if (previousPaths === null) return []
  const before = new Set(previousPaths)
  const after = new Set(nextPaths)
  const dirs = new Set<string>()
  for (const path of [...previousPaths, ...nextPaths]) {
    if (before.has(path) && after.has(path)) continue
    const folder = folderOfKey(path)
    const dir = nearestLoadedDir(parentDirOf(folder ?? path), loadedDirs)
    if (dir !== null) dirs.add(dir)
    // Folded folder changes can occur at any depth, so refetch all loaded descendants.
    if (folder !== null) {
      for (const loaded of loadedDirs) {
        if (loaded === folder || loaded.startsWith(`${folder}/`)) dirs.add(loaded)
      }
    }
  }
  return [...dirs].sort()
}

// Subdirs missing from a refetched listing, so callers can evict their stale caches.
export function vanishedDirPaths(
  before: readonly DirEntry[],
  after: readonly DirEntry[],
): string[] {
  const kept = new Set(after.filter((e) => e.is_dir).map((e) => e.path))
  return before.filter((e) => e.is_dir && !kept.has(e.path)).map((e) => e.path)
}
