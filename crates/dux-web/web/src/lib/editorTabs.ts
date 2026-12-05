// Pure reducers for client-only editor tabs. The store keeps one EditorTabsState
// per root while Monaco buffers live in EditorBody keyed by tab id.

export type EditorTabMode = "file" | "diff" // reuses the EditorViewMode shape

export interface EditorTab {
  id: string // client uid (injected generator; not a server id)
  path: string // worktree-relative
  mode: EditorTabMode
  preview: boolean // true = italic preview tab (reusable/replaceable)
  dirty: boolean // mirrored up from the buffer, for the strip dot + close gating
}

export interface EditorTabsState {
  tabs: EditorTab[]
  activeId: string | null
}

export function emptyTabsState(): EditorTabsState {
  return { tabs: [], activeId: null }
}

// VS Code preview-tab open: reuses a clean preview tab's id, and leaves an
// existing tab's mode intact when `opts.mode` is omitted.
export function openFile(
  state: EditorTabsState,
  path: string,
  opts: { mode?: EditorTabMode; pin?: boolean; newId: () => string },
): EditorTabsState {
  const pin = opts.pin ?? false
  const explicitMode = opts.mode

  const existing = state.tabs.find((t) => t.path === path)
  if (existing) {
    const tabs = state.tabs.map((t) => {
      if (t.id !== existing.id) return t
      return {
        ...t,
        mode: explicitMode ?? t.mode,
        preview: pin ? false : t.preview,
      }
    })
    return { tabs, activeId: existing.id }
  }

  const newTabMode = explicitMode ?? "file"

  const previewTab = state.tabs.find((t) => t.preview && !t.dirty)
  if (previewTab) {
    const tabs = state.tabs.map((t) =>
      t.id === previewTab.id
        ? { ...t, path, mode: newTabMode, preview: !pin, dirty: false }
        : t,
    )
    return { tabs, activeId: previewTab.id }
  }

  const id = opts.newId()
  const tab: EditorTab = { id, path, mode: newTabMode, preview: !pin, dirty: false }
  return { tabs: [...state.tabs, tab], activeId: id }
}

export function pinTab(state: EditorTabsState, id: string): EditorTabsState {
  return {
    ...state,
    tabs: state.tabs.map((t) => (t.id === id ? { ...t, preview: false } : t)),
  }
}

// Returns the same state reference when unchanged so per-keystroke calls
// let the store skip setState and avoid store-wide re-renders.
export function setTabDirty(
  state: EditorTabsState,
  id: string,
  dirty: boolean,
): EditorTabsState {
  const target = state.tabs.find((t) => t.id === id)
  if (!target || target.dirty === dirty) return state
  return {
    ...state,
    tabs: state.tabs.map((t) => (t.id === id ? { ...t, dirty } : t)),
  }
}

export function setTabMode(
  state: EditorTabsState,
  id: string,
  mode: EditorTabMode,
): EditorTabsState {
  return {
    ...state,
    tabs: state.tabs.map((t) => (t.id === id ? { ...t, mode } : t)),
  }
}

export function activateTab(
  state: EditorTabsState,
  id: string,
): EditorTabsState {
  return { ...state, activeId: id }
}

export function closeTab(state: EditorTabsState, id: string): EditorTabsState {
  const wasActive = state.activeId === id
  const nextId = wasActive ? nextActiveId(state.tabs, id, state.activeId) : state.activeId
  const tabs = state.tabs.filter((t) => t.id !== id)
  return { tabs, activeId: tabs.length === 0 ? null : nextId }
}

// Expects the pre-close tab list; prefers the right neighbor, then left.
export function nextActiveId(
  tabs: EditorTab[],
  closingId: string,
  activeId: string | null,
): string | null {
  void activeId
  const idx = tabs.findIndex((t) => t.id === closingId)
  if (idx === -1) return null
  if (idx + 1 < tabs.length) return tabs[idx + 1].id
  if (idx - 1 >= 0) return tabs[idx - 1].id
  return null
}

export function shouldConfirmClose(state: EditorTabsState, id: string): boolean {
  return state.tabs.find((t) => t.id === id)?.dirty ?? false
}

export function shouldPromoteOnEdit(
  tab: EditorTab | undefined,
  newDirty: boolean,
): boolean {
  return tab !== undefined && tab.preview && newDirty
}

function underPath(tabPath: string, base: string): boolean {
  return tabPath === base || tabPath.startsWith(`${base}/`)
}

// Closes any tab already at a destination path (Monaco disposal requires unique
// paths) and returns the same state reference when nothing matches.
export function renameTabPaths(
  state: EditorTabsState,
  from: string,
  to: string,
): EditorTabsState {
  const matchingFrom = state.tabs.filter((t) => underPath(t.path, from))
  if (matchingFrom.length === 0) return state

  const fromIds = new Set(matchingFrom.map((t) => t.id))
  const newPathFor = (tabPath: string) =>
    tabPath === from ? to : to + tabPath.slice(from.length)
  const newPaths = new Set(matchingFrom.map((t) => newPathFor(t.path)))

  const collidingIds = state.tabs
    .filter((t) => !fromIds.has(t.id) && newPaths.has(t.path))
    .map((t) => t.id)

  let working = state
  for (const id of collidingIds) {
    working = closeTab(working, id)
  }

  return {
    ...working,
    tabs: working.tabs.map((t) =>
      fromIds.has(t.id) ? { ...t, path: newPathFor(t.path) } : t,
    ),
  }
}

export function closeTabsUnderPath(
  state: EditorTabsState,
  path: string,
): EditorTabsState {
  const matching = state.tabs.filter((t) => underPath(t.path, path))
  if (matching.length === 0) return state
  let working = state
  for (const tab of matching) {
    working = closeTab(working, tab.id)
  }
  return working
}

// Gates Rename so an unsaved buffer is not discarded by the post-rename refetch.
export function hasDirtyUnderPath(
  state: EditorTabsState,
  path: string,
): boolean {
  return state.tabs.some((t) => underPath(t.path, path) && t.dirty)
}

// Beforeunload predicate: store dirty flags outlive EditorBody while drafts stay cached.
export function hasAnyDirtyTab(
  states: Record<string, EditorTabsState>,
): boolean {
  return Object.values(states).some((s) => s.tabs.some((t) => t.dirty))
}

export interface SaveResolution {
  tone: "success" | "warning"
  message: string
}

// Caller must read `tabStillOpen` from live state at resolve time: a mid-save
// delete still writes the file back to disk and must warn instead of saying Saved.
export function saveResolutionOutcome(
  path: string,
  tabStillOpen: boolean,
): SaveResolution {
  if (!tabStillOpen) {
    return {
      tone: "warning",
      message: `${path} was deleted while this save was in flight. The edit was still written back to disk at that path.`,
    }
  }
  return { tone: "success", message: `Saved ${path}` }
}
