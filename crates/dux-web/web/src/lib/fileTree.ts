// Pure lazy-tree helpers; directory listings are fetched on expand and cached by path.
import type { Notice } from "./notify"

// One directory entry from the server's `/files/tree` route (mirrors the Rust
// `DirEntryInfo`), pre-sorted dirs-first, case-insensitive.
export interface DirEntry {
  name: string
  // Worktree-relative path.
  path: string
  // Includes in-worktree symlinked dirs.
  is_dir: boolean
  // Symlinked dirs escaping the worktree have is_dir=false and expandable=false.
  is_symlink: boolean
  expandable: boolean
}

// Cached directory state keyed by dirPath (`""` = root).
export type DirState =
  | { status: "loading" }
  | { status: "error"; message: Notice }
  | { status: "loaded"; entries: DirEntry[] }

export function ancestorDirs(filePath: string): string[] {
  const segments = filePath.split("/").filter(Boolean)
  const dirs: string[] = []
  let acc = ""
  for (let i = 0; i < segments.length - 1; i++) {
    acc = acc ? `${acc}/${segments[i]}` : segments[i]
    dirs.push(acc)
  }
  return dirs
}

export function dirsToLoadFor(filePath: string, loaded: Set<string>): string[] {
  return ["", ...ancestorDirs(filePath)].filter((d) => !loaded.has(d))
}

export interface TreeRow {
  path: string
  name: string
  depth: number
  isDir: boolean
  expandable: boolean
  isSymlink: boolean
  // For dir rows and placeholders: "loading" while fetching/uncached, "error" on failure.
  state: "idle" | "loading" | "error"
  // Discriminant for placeholder rows (avoids colliding with real files named __loading__/__error__).
  kind: "entry" | "loading" | "error"
  // True for a dir cached as loaded with zero children, regardless of expansion.
  empty: boolean
}

// Strictly nested cached dir paths (excludes `path` itself), used to evict subtrees on collapse.
export function descendantDirPaths(
  dirs: Map<string, DirState>,
  path: string,
): string[] {
  const prefix = `${path}/`
  return [...dirs.keys()].filter((k) => k.startsWith(prefix))
}

function entryState(
  entry: DirEntry,
  expanded: boolean,
  childState: DirState | undefined,
): TreeRow["state"] {
  if (!entry.is_dir) return "idle"
  if (childState?.status === "error") return "error"
  if (expanded && childState?.status !== "loaded") return "loading"
  return "idle"
}

function entryRow(
  entry: DirEntry,
  depth: number,
  expanded: boolean,
  childState: DirState | undefined,
): TreeRow {
  return {
    path: entry.path,
    name: entry.name,
    depth,
    isDir: entry.is_dir,
    expandable: entry.expandable,
    isSymlink: entry.is_symlink,
    state: entryState(entry, expanded, childState),
    kind: "entry",
    empty:
      entry.is_dir &&
      childState?.status === "loaded" &&
      childState.entries.length === 0,
  }
}

function placeholderRow(
  path: string,
  depth: number,
  state: "loading" | "error",
): TreeRow {
  return {
    path: `${path}/__${state}__`,
    name: "",
    depth,
    isDir: false,
    expandable: false,
    isSymlink: false,
    state,
    kind: state,
    empty: false,
  }
}

function expandedChildRows(
  dirs: Map<string, DirState>,
  expanded: Set<string>,
  entry: DirEntry,
  childState: DirState | undefined,
  depth: number,
): TreeRow[] {
  if (!entry.is_dir || !expanded.has(entry.path)) return []
  if (childState?.status === "loaded") {
    return flattenLazy(dirs, expanded, entry.path, depth + 1)
  }
  const state = childState?.status === "error" ? "error" : "loading"
  return [placeholderRow(entry.path, depth + 1, state)]
}

// Flattens loaded expanded dirs into render rows (returns [] if root is unloaded,
// emitting a loading/error placeholder for expanded uncached or failed dirs).
export function flattenLazy(
  dirs: Map<string, DirState>,
  expanded: Set<string>,
  rootDir = "",
  depth = 0,
): TreeRow[] {
  const state = dirs.get(rootDir)
  if (!state || state.status !== "loaded") return []
  const rows: TreeRow[] = []
  for (const entry of state.entries) {
    const isExpanded = entry.is_dir && expanded.has(entry.path)
    const childState = dirs.get(entry.path)
    rows.push(entryRow(entry, depth, isExpanded, childState))
    rows.push(
      ...expandedChildRows(dirs, expanded, entry, childState, depth),
    )
  }
  return rows
}
