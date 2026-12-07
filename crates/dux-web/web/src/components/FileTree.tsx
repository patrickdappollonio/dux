import type { StatusLookup } from "@/lib/changedFiles"
import {
  useRef,
  useState,
  useMemo,
  useCallback,
  useEffect,
  useLayoutEffect,
} from "react"
import { ChevronRight } from "lucide-react"
import { cn } from "@/lib/utils"
import { Spinner } from "@/components/Spinner"
import { FailedLoad, RetryButton } from "@/components/ui/retry-button"
import { ScrollArea } from "@/components/ui/scroll-area"
import { EmptyState, ListLine } from "@/components/ui/empty"
import { ContextMenu, ContextMenuTrigger } from "@/components/ui/context-menu"
import { FileStatusIcon } from "@/components/FileStatusIcon"
import { FileTreeContextMenu } from "@/components/FileTreeContextMenu"
import { FileTreeIcon } from "@/components/FileTreeIcon"
import { dirIconKind, fileIconKind } from "@/lib/fileIcons"
import { fileApi } from "@/lib/fileApi"
import { replyNotice } from "@/lib/jsonRequest"
import { notifyError } from "@/lib/notify"
import { renderProse } from "@/lib/prose"
import { dragCarriesFiles } from "@/lib/fileDrop"
import { classifyDroppedItems } from "@/lib/editorDrop"
import type { DroppedItems } from "@/lib/editorDrop"
import { useFilePicker } from "@/hooks/use-file-picker"
import { useIsCoarsePointer } from "@/hooks/use-coarse-pointer"
import { useIsMobile } from "@/hooks/use-mobile"
import { targetDirForCreate } from "@/lib/fileTreeOps"
import {
  ancestorDirs,
  descendantDirPaths,
  dirsToLoadFor,
  flattenLazy,
} from "@/lib/fileTree"
import type { DirState } from "@/lib/fileTree"
import { vanishedDirPaths } from "@/lib/fileTreeFreshness"
import type { EditorRoot } from "@/lib/editorRoot"

const noop = () => {}

// Row heights in px for virtualization; touch uses 32px (below the 40px floor)
// because a mis-tap on a neighbouring row only previews another file.
const ROW_HEIGHT = 28
const TOUCH_ROW_HEIGHT = 32
const OVERSCAN = 10 // rows to render above/below the viewport

interface FileTreeProps {
  root: EditorRoot
  openPath: string | null
  changed: StatusLookup
  // Ancestor chain fetched and expanded on mount only.
  initialPath: string | null
  // Double-click fires two preview calls before `{ pin: true }`; callers must handle idempotent re-opens.
  onOpen: (path: string, opts?: { pin?: boolean }) => void
  onNewFile?: (dir: string) => void
  onNewFolder?: (dir: string) => void
  onRename?: (path: string, isDir: boolean) => void
  onMove?: (path: string, isDir: boolean) => void
  onDelete?: (path: string, isDir: boolean) => void
  onInfo?: (path: string) => void
  // Force-refetches and expands `dirs` when `nonce` changes (after tree mutations).
  revalidate?: { dirs: string[]; nonce: number } | null
  // Unlike `revalidate`, refetches `dirs` in place when `nonce` changes: no spinner,
  // no auto-expansion, and failures silently keep the previous listing.
  refresh?: { dirs: readonly string[]; nonce: number } | null
  // Fired with the batch's nonce when `refresh` settles, or on unmount if still in flight.
  onRefreshSettled?: (nonce: number) => void
  // Reports resolved (non-loading, non-errored) cached directories after each commit.
  onLoadedDirsChange?: (dirs: string[]) => void
  // Paths removed from a previously loaded listing during a `refresh`.
  onEntriesGone?: (paths: string[]) => void
  fileDropEnabled?: boolean
  // `dir` is worktree-relative (`""` for root); `dropped` separates files from rejected folders.
  onFilesDropped?: (dir: string, dropped: DroppedItems) => void
  // Disables write menu items with this reason; drops are still intercepted so the browser won't navigate.
  writeBlocked?: string | null
}

// Sentinel drop-target key for the root filler: top-level files also target "",
// so drop highlighting keys on row identity rather than destination directory.
const ROOT_DROP_KEY = "\u0000root"

export function FileTree({
  root,
  openPath,
  changed,
  initialPath,
  onOpen,
  onNewFile = noop,
  onNewFolder = noop,
  onRename = noop,
  onMove = noop,
  onDelete = noop,
  onInfo = noop,
  revalidate = null,
  refresh = null,
  onRefreshSettled,
  onLoadedDirsChange,
  onEntriesGone,
  fileDropEnabled = false,
  onFilesDropped,
  writeBlocked = null,
}: FileTreeProps) {
  const { input: pickerInput, open: openFilePicker } = useFilePicker()
  const uploadInto = (dir: string) => {
    void openFilePicker().then((files) => {
      if (files.length > 0) onFilesDropped?.(dir, { files, folders: [] })
    })
  }

  // The lazy loaded-directory cache: dirPath ("" = root) → DirState.
  const [dirs, setDirs] = useState<Map<string, DirState>>(() => new Map())
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set())
  const [dropKey, setDropKey] = useState<string | null>(null)
  // State (not a ref) so the ResizeObserver effect attaches when the viewport mounts.
  const [viewportEl, setViewportEl] = useState<HTMLDivElement | null>(null)
  const [scrollTop, setScrollTop] = useState(0)
  const [viewportHeight, setViewportHeight] = useState(400)
  // Dirs already requested (loading, loaded, or errored); kept on failure so
  // effects do not retry in a loop (only Retry, revalidate, or collapse clears it).
  const requestedRef = useRef<Set<string>>(new Set())
  const unmountedRef = useRef(false)
  const requestTokenRef = useRef<Map<string, number>>(new Map())
  // Latest directory cache for async background-refresh callbacks.
  const dirsRef = useRef<Map<string, DirState>>(new Map())
  const onEntriesGoneRef = useRef(onEntriesGone)

  // Unsettled refresh nonce, flushed to `onRefreshSettled` on unmount.
  const pendingRefreshRef = useRef<number | null>(null)

  useEffect(() => {
    return () => {
      unmountedRef.current = true
    }
  }, [])

  useEffect(() => {
    if (!viewportEl) return
    // ResizeObserver delivers an initial notification on observe(), so this
    // both seeds the height and tracks later resizes.
    const ro = new ResizeObserver(() =>
      setViewportHeight(viewportEl.clientHeight),
    )
    ro.observe(viewportEl)
    return () => ro.disconnect()
  }, [viewportEl])

  const fetchDir = useCallback(
    (dir: string, asked = false) => {
      requestedRef.current.add(dir)
      const token = (requestTokenRef.current.get(dir) ?? 0) + 1
      requestTokenRef.current.set(dir, token)
      setDirs((prev) => {
        const next = new Map(prev)
        next.set(dir, { status: "loading" })
        return next
      })
      fileApi
        .tree(root, dir)
        .then((result) => {
          if (unmountedRef.current || requestTokenRef.current.get(dir) !== token)
            return
          setDirs((prev) => {
            const next = new Map(prev)
            next.set(dir, { status: "loaded", entries: result.entries })
            return next
          })
        })
        .catch((e) => {
          if (unmountedRef.current || requestTokenRef.current.get(dir) !== token)
            return
          const message = replyNotice(e, "could not list directory")
          if (asked && dir !== "") notifyError(message)
          // Keep marked as requested so ancestor effects do not retry failures in a loop.
          setDirs((prev) => {
            const next = new Map(prev)
            next.set(dir, {
              status: "error",
              message,
            })
            return next
          })
        })
    },
    [root],
  )

  const refetchInPlace = useCallback(
    (dir: string) => {
      const token = (requestTokenRef.current.get(dir) ?? 0) + 1
      requestTokenRef.current.set(dir, token)
      return fileApi
        .tree(root, dir)
        .then((result) => {
          if (unmountedRef.current || requestTokenRef.current.get(dir) !== token)
            return
          const before = dirsRef.current.get(dir)
          // Skip if collapse evicted this dir while in flight; accept even if "loading"
          // because this request superseded the earlier token.
          if (!before) return
          const gone =
            before.status === "loaded"
              ? vanishedDirPaths(before.entries, result.entries)
              : []
          if (before.status === "loaded") {
            const kept = new Set(result.entries.map((entry) => entry.path))
            const left = before.entries
              .filter((entry) => !kept.has(entry.path))
              .map((entry) => entry.path)
            if (left.length > 0) onEntriesGoneRef.current?.(left)
          }
          const evict = gone.flatMap((d) => [
            d,
            ...descendantDirPaths(dirsRef.current, d),
          ])
          for (const d of evict) requestedRef.current.delete(d)
          setDirs((prev) => {
            const next = new Map(prev)
            next.set(dir, { status: "loaded", entries: result.entries })
            for (const d of evict) next.delete(d)
            return next
          })
          if (evict.length > 0) {
            setExpanded((prev) => {
              const next = new Set(prev)
              for (const d of evict) next.delete(d)
              return next
            })
          }
        })
        .catch((e) => {
          if (unmountedRef.current || requestTokenRef.current.get(dir) !== token)
            return
          // Keep an existing listing silently on error, but surface errors for a "loading"
          // dir because this request superseded its original fetch.
          if (dirsRef.current.get(dir)?.status !== "loading") return
          setDirs((prev) => {
            const next = new Map(prev)
            next.set(dir, {
              status: "error",
              message: replyNotice(e, "could not list directory"),
            })
            return next
          })
        })
    },
    [root],
  )

  useEffect(() => {
    dirsRef.current = dirs
  })

  const loadedDirsKey = useMemo(
    () =>
      JSON.stringify(
        [...dirs]
          .filter(([, state]) => state.status === "loaded")
          .map(([dir]) => dir)
          .sort(),
      ),
    [dirs],
  )
  // Read callbacks via refs so inline props do not re-trigger effects on re-render.
  const onLoadedDirsChangeRef = useRef(onLoadedDirsChange)
  const onRefreshSettledRef = useRef(onRefreshSettled)
  useLayoutEffect(() => {
    onEntriesGoneRef.current = onEntriesGone
    onLoadedDirsChangeRef.current = onLoadedDirsChange
    onRefreshSettledRef.current = onRefreshSettled
  })

  // Layout effect so the caller learns the loaded directories in the same commit
  // they paint, before a focus event can trigger a refresh against an empty list.
  useLayoutEffect(() => {
    onLoadedDirsChangeRef.current?.(JSON.parse(loadedDirsKey) as string[])
  }, [loadedDirsKey])

  // Flush any in-flight refresh nonce on unmount so the caller's refresh gate does not stall.
  useEffect(() => {
    return () => {
      const pending = pendingRefreshRef.current
      if (pending !== null) onRefreshSettledRef.current?.(pending)
    }
  }, [])

  useEffect(() => {
    if (!refresh) return
    const nonce = refresh.nonce
    pendingRefreshRef.current = nonce
    void Promise.all(refresh.dirs.map((d) => refetchInPlace(d))).then(() => {
      if (unmountedRef.current) return
      if (pendingRefreshRef.current === nonce) pendingRefreshRef.current = null
      onRefreshSettledRef.current?.(nonce)
    })
    // Only a nonce change retriggers this effect.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [refresh?.nonce])

  useEffect(() => {
    const target = initialPath ?? ""
    const toLoad = dirsToLoadFor(target, requestedRef.current)
    for (const d of toLoad) fetchDir(d)
    if (initialPath) {
      setExpanded((prev) => {
        const next = new Set(prev)
        for (const d of dirsToLoadFor(initialPath, new Set([""])))
          next.add(d)
        return next
      })
    }
    // Mount-only: the editor body remounts per session and open, and
    // `initialPath` is fixed for a mount.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  // Limits the missing-file parent refetch to once per open path to avoid looping on absent files.
  const revealCheckedRef = useRef<string | null>(null)
  // One-shot per `openPath`: without the latch every `dirs` change re-adds the
  // ancestors to `expanded`, overriding a user who collapsed one. After the
  // initial reveal, the user's collapse wins.
  const autoExpandedRef = useRef<string | null>(null)

  useEffect(() => {
    if (!openPath) return
    const missing = dirsToLoadFor(openPath, requestedRef.current)
    for (const d of missing) fetchDir(d)
    if (revealCheckedRef.current !== openPath) {
      const parents = ancestorDirs(openPath)
      const parent = parents.length > 0 ? parents[parents.length - 1] : ""
      const st = dirs.get(parent)
      if (st?.status === "loaded") {
        revealCheckedRef.current = openPath
        if (!st.entries.some((e) => e.path === openPath)) fetchDir(parent)
      }
    }
    if (autoExpandedRef.current !== openPath) {
      autoExpandedRef.current = openPath
      setExpanded((prev) => {
        const wanted = dirsToLoadFor(openPath, new Set([""]))
        if (wanted.every((d) => prev.has(d))) return prev
        const next = new Set(prev)
        for (const d of wanted) next.add(d)
        return next
      })
    }
  }, [openPath, dirs, fetchDir])

  useEffect(() => {
    if (!revalidate) return
    for (const d of revalidate.dirs) {
      requestedRef.current.delete(d)
      // `fetchDir` sets loading state synchronously before the async request.
      // eslint-disable-next-line react-hooks/set-state-in-effect
      fetchDir(d)
    }
    setExpanded((prev) => {
      if (revalidate.dirs.every((d) => d === "" || prev.has(d))) return prev
      const next = new Set(prev)
      for (const d of revalidate.dirs) {
        if (d !== "") next.add(d)
      }
      return next
    })
    // Only the nonce may retrigger this: `dirs` would refetch on every unrelated
    // directory load, and `fetchDir` is stable per root.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [revalidate?.nonce])

  const toggle = useCallback(
    (path: string, expandable: boolean) => {
      if (expanded.has(path)) {
        // Collapsing evicts this dir's listing and every descendant's, so a huge
        // subtree does not linger in memory; re-expanding refetches.
        const toEvict = [path, ...descendantDirPaths(dirs, path)]
        setDirs((prev) => {
          const next = new Map(prev)
          for (const d of toEvict) next.delete(d)
          return next
        })
        for (const d of toEvict) requestedRef.current.delete(d)
        setExpanded((prev) => {
          const next = new Set(prev)
          for (const d of toEvict) next.delete(d)
          return next
        })
      } else {
        setExpanded((prev) => {
          const next = new Set(prev)
          next.add(path)
          return next
        })
        if (expandable && !requestedRef.current.has(path)) fetchDir(path, true)
      }
    },
    [fetchDir, dirs, expanded],
  )

  const rows = useMemo(() => flattenLazy(dirs, expanded), [dirs, expanded])

  const rootState = dirs.get("")

  const coarse = useIsCoarsePointer()
  const mobile = useIsMobile()
  const rowHeight = coarse || mobile ? TOUCH_ROW_HEIGHT : ROW_HEIGHT
  const totalHeight = rows.length * rowHeight

  const firstVisible = Math.max(0, Math.floor(scrollTop / rowHeight) - OVERSCAN)
  const lastVisible = Math.min(
    rows.length - 1,
    Math.ceil((scrollTop + viewportHeight) / rowHeight) + OVERSCAN,
  )
  const visibleRows = rows.slice(firstVisible, lastVisible + 1)

  // `stopPropagation` stops row drops from bubbling to the root filler; `dragleave`
  // skips a depth counter because crossing into a child self-heals on the next `dragover`.
  const dropHandlers = useCallback(
    (key: string, dir: string) => {
      if (!fileDropEnabled || !onFilesDropped) return {}
      const claim = (e: React.DragEvent) => {
        if (!dragCarriesFiles(e.dataTransfer?.types)) return false
        e.preventDefault()
        e.stopPropagation()
        return true
      }
      return {
        onDragEnter: (e: React.DragEvent) => {
          if (claim(e)) setDropKey(key)
        },
        onDragOver: (e: React.DragEvent) => {
          if (!claim(e)) return
          e.dataTransfer.dropEffect = "copy"
          setDropKey(key)
        },
        onDragLeave: (e: React.DragEvent) => {
          if (!dragCarriesFiles(e.dataTransfer?.types)) return
          e.stopPropagation()
          setDropKey((current) => (current === key ? null : current))
        },
        onDrop: (e: React.DragEvent) => {
          if (!claim(e)) return
          setDropKey(null)
          // Report even empty results: some browsers strip dropped folders from DataTransfer.
          onFilesDropped(
            dir,
            classifyDroppedItems(
              Array.from(e.dataTransfer.files ?? []),
              Array.from(e.dataTransfer.items ?? []),
            ),
          )
        },
      }
    },
    [fileDropEnabled, onFilesDropped],
  )

  const dropClass = (key: string) =>
    dropKey === key && "bg-primary/10 ring-1 ring-primary"

  // Keep loading, error, and empty states inside ScrollArea so the viewport ref exists from first paint.
  return (
    <ScrollArea
      className="min-h-0 flex-1"
      viewportRef={setViewportEl}
      onViewportScroll={(e) => {
        setScrollTop(e.currentTarget.scrollTop)
        // Track height here too: cheap, and covers environments where the
        // ResizeObserver is inert.
        setViewportHeight(e.currentTarget.clientHeight)
      }}
    >
      {/* Mounted eagerly so menu clicks reach the hidden input within user activation. */}
      {pickerInput}
      <ContextMenu>
      <ContextMenuTrigger
        render={
          <div
            data-testid="file-tree-drop-surface"
            // Fills the space below the last row so right-clicks and drops there target the worktree root.
            {...dropHandlers(ROOT_DROP_KEY, "")}
            className={cn("min-h-full rounded p-1", dropClass(ROOT_DROP_KEY))}
          />
        }
      >
        {!rootState || rootState.status === "loading" ? (
          <ListLine>
            <Spinner kind="ring" size="md" tone="muted" />
          </ListLine>
        ) : rootState.status === "error" ? (
          <FailedLoad
            layout="list"
            message={
              typeof rootState.message === "string"
                ? rootState.message
                : renderProse(rootState.message)
            }
            onRetry={() => fetchDir("")}
          />
        ) : rootState.entries.length === 0 ? (
          <EmptyState size="compact" title="No files in this worktree." />
        ) : (
          <div style={{ height: totalHeight, position: "relative" }}>
        <ul
          style={{
            position: "absolute",
            top: firstVisible * rowHeight,
            left: 0,
            right: 0,
          }}
          className="flex flex-col"
        >
          {visibleRows.map((row) =>
            row.isDir ? (
              <li key={row.path}>
                <ContextMenu>
                  <ContextMenuTrigger
                    render={
                      <button
                        type="button"
                        onClick={() => toggle(row.path, row.expandable)}
                        // Prevent right-click from also opening the outer root context menu.
                        onContextMenu={(e) => e.stopPropagation()}
                        aria-expanded={expanded.has(row.path)}
                        {...dropHandlers(
                          row.path,
                          targetDirForCreate({ kind: "dir", path: row.path }),
                        )}
                        className={cn(
                          "flex w-full items-center gap-1 rounded py-1 pr-1 text-left hover:bg-muted",
                          dropClass(row.path),
                        )}
                        style={{
                          paddingLeft: `${row.depth * 0.75 + 0.25}rem`,
                          height: rowHeight,
                        }}
                      />
                    }
                  >
                    {row.state === "loading" ? (
                      <Spinner kind="ring" size="sm" tone="muted" />
                    ) : (
                      <ChevronRight
                        className={cn(
                          "size-3.5 shrink-0 text-muted-foreground transition-transform",
                          expanded.has(row.path) && "rotate-90",
                        )}
                      />
                    )}
                    <FileTreeIcon
                      kind={dirIconKind({
                        open: expanded.has(row.path),
                        empty: row.empty,
                      })}
                    />
                    <span className="min-w-0 flex-1 truncate text-sm font-medium">
                      {row.name}
                    </span>
                    {/* A folded folder is a changed row of its own, and so is
                        any folder inside one. */}
                    {changed.get(row.path) && (
                      <FileStatusIcon status={changed.get(row.path)!} />
                    )}
                  </ContextMenuTrigger>
                  <FileTreeContextMenu
                    variant="dir"
                    onNewFile={() =>
                      onNewFile(targetDirForCreate({ kind: "dir", path: row.path }))
                    }
                    onNewFolder={() =>
                      onNewFolder(
                        targetDirForCreate({ kind: "dir", path: row.path }),
                      )
                    }
                    canUpload={fileDropEnabled}
                    onUpload={() =>
                      uploadInto(targetDirForCreate({ kind: "dir", path: row.path }))
                    }
                    onRename={() => onRename(row.path, true)}
                    onMove={() => onMove(row.path, true)}
                    onDelete={() => onDelete(row.path, true)}
                    onInfo={() => onInfo(row.path)}
                    writeBlocked={writeBlocked}
                  />
                </ContextMenu>
              </li>
            ) : row.kind === "loading" ? (
              <li key={row.path}>
                <div
                  className="flex items-center gap-1 py-1 pr-1 text-muted-foreground"
                  style={{
                    paddingLeft: `${row.depth * 0.75 + 0.25}rem`,
                    height: rowHeight,
                  }}
                >
                  {/* The spinner stands in the tree's 14px chevron column, so
                      it lines up with the chevrons of the rows above. */}
                  <Spinner kind="ring" size="sm" />
                  <span className="text-sm">Loading…</span>
                </div>
              </li>
            ) : row.kind === "error" ? (
              <li key={row.path}>
                {/* The whole row is the button, at the tree's row height, below
                    the 40px touch floor: its neighbours above and below are
                    the tree's other rows, which are as tall. */}
                <RetryButton
                  size="treeRow"
                  listRow={{
                    height: rowHeight,
                    indentRem: row.depth * 0.75 + 0.25,
                  }}
                  label="Failed to load. Retry"
                  onRetry={() =>
                    fetchDir(row.path.slice(0, -"/__error__".length), true)
                  }
                />
              </li>
            ) : (
              <li key={row.path}>
                <ContextMenu>
                  <ContextMenuTrigger
                    render={
                      <button
                        type="button"
                        onClick={() => onOpen(row.path)}
                        onDoubleClick={() => onOpen(row.path, { pin: true })}
                        // Prevent right-click from also opening the outer root context menu.
                        onContextMenu={(e) => e.stopPropagation()}
                        {...dropHandlers(
                          row.path,
                          targetDirForCreate({ kind: "file", path: row.path }),
                        )}
                        style={{
                          paddingLeft: `${row.depth * 0.75 + 0.25}rem`,
                          height: rowHeight,
                        }}
                        className={cn(
                          "flex w-full items-center gap-1.5 rounded py-1 pr-1 text-left hover:bg-muted",
                          row.path === openPath && "bg-muted",
                          dropClass(row.path),
                        )}
                      />
                    }
                  >
                    <FileTreeIcon kind={fileIconKind(row.path)} />
                    <span className="min-w-0 flex-1 truncate text-sm">
                      {row.name}
                    </span>
                    {changed.get(row.path) && (
                      <FileStatusIcon status={changed.get(row.path)!} />
                    )}
                  </ContextMenuTrigger>
                  <FileTreeContextMenu
                    variant="file"
                    onNewFile={() =>
                      onNewFile(
                        targetDirForCreate({ kind: "file", path: row.path }),
                      )
                    }
                    onNewFolder={() =>
                      onNewFolder(
                        targetDirForCreate({ kind: "file", path: row.path }),
                      )
                    }
                    canUpload={fileDropEnabled}
                    onUpload={() =>
                      uploadInto(targetDirForCreate({ kind: "file", path: row.path }))
                    }
                    onRename={() => onRename(row.path, false)}
                    onMove={() => onMove(row.path, false)}
                    onDelete={() => onDelete(row.path, false)}
                    onInfo={() => onInfo(row.path)}
                    writeBlocked={writeBlocked}
                  />
                </ContextMenu>
              </li>
              ),
            )}
          </ul>
          </div>
        )}
      </ContextMenuTrigger>
      <FileTreeContextMenu
        variant="root"
        onNewFile={() => onNewFile(targetDirForCreate({ kind: "root" }))}
        onNewFolder={() => onNewFolder(targetDirForCreate({ kind: "root" }))}
        canUpload={fileDropEnabled}
        onUpload={() => uploadInto(targetDirForCreate({ kind: "root" }))}
        onRename={noop}
        onMove={noop}
        onDelete={noop}
        onInfo={noop}
        writeBlocked={writeBlocked}
      />
      </ContextMenu>
    </ScrollArea>
  )
}
