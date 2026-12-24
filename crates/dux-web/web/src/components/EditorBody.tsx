import { renderNotice } from "@/components/renderNotice"
// Shared editor body mounted by either EditorOverlay or StandaloneEditor, never
// both at once, so Monaco models and buffers stay single-owner.
import { changedStatusLookup } from "@/lib/changedFiles"
import { lazy, Suspense, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react"
import {
  Check,
  ChevronLeft,
  CircleAlert,
  ExternalLink,
  Code2,
  Eye,
  FileCode2,
  FilePlus,
  FileText,
  GitCompare,
  Laptop,
  PanelLeftClose,
  PanelLeftOpen,
  Pencil,
  RefreshCw,
  Save,
  SquareTerminal,
  X,
} from "lucide-react"
import type { PanelImperativeHandle } from "react-resizable-panels"
import { type Notice, notify, notifyBusy, notifyError, notifyInfo, notifySuccess } from "@/lib/notify"
import { EDITOR_TAB_REL } from "@/lib/openerPage"
import { chip, endProse, prose } from "@/lib/prose"
import { matchCharRanges } from "@/lib/searchMatch"
import { fileApi } from "@/lib/fileApi"
import { errorNotice } from "@/lib/jsonRequest"
import { OPEN_IN_EDITORS } from "@/lib/editors"
import {
  bufferReadEncoding,
  bufferSaveEncoding,
  isBufferDirty,
  changeSignalFor,
  isBufferStale,
  pruneByIds,
  pruneSetByIds,
  unionRevalidateBatch,
} from "@/lib/editorBuffers"
import type { ChangesSliceView, TabBuffer } from "@/lib/editorBuffers"
import { isAllDeleteDiff } from "@/lib/diffPresentation"
import { diffHeadBanner } from "@/lib/diffHeadBanner"
import { loadRootDrafts, storeRootDrafts } from "@/lib/editorDrafts"
import { laneKey, useLaneBusy } from "@/lib/editorLane"
import {
  dismissNotice,
  encodingNotices,
  encodingBusyReason,
  encodingLabel,
  noticeDismissed,
  sameSaveEncoding,
  type SaveEncoding,
} from "@/lib/editorEncoding"
import {
  rootHasDiff,
  rootKey,
  rootPtyId,
  rootSessionId,
  type EditorRoot,
} from "@/lib/editorRoot"
import { hasDirtyUnderPath, shouldPromoteOnEdit } from "@/lib/editorTabs"
import type { EditorTab } from "@/lib/editorTabs"
import {
  isAtOrUnder,
  joinName,
  parentDir,
  renameTarget as computeRenameTarget,
} from "@/lib/fileTreeOps"
import { performMove } from "@/lib/moveEntry"
import { deletedMessage, renamedMessage } from "@/lib/editorMutations"
import {
  effectiveLanguageLabel,
  languageOverrideFor,
  languagePickerEntries,
  pruneLanguageOverrides,
  retargetLanguageOverrides,
  withLanguageOverride,
} from "@/lib/editorLanguage"
import type { RegisteredLanguage } from "@/lib/editorLanguage"
import { loadRegisteredLanguages } from "@/lib/monacoLanguages"
import { isLocalAccessHost } from "@/lib/localAccess"
import {
  EDITOR_CONTENT_MIN_SIZE_PROP,
  EDITOR_CONTENT_PANEL_ID,
  EDITOR_LAYOUT_ID,
  editorMountLayout,
  EXPLORER_LAYOUT_KEY,
  EXPLORER_MIN_SIZE_PROP,
  EXPLORER_PANEL_ID,
  explorerExpandTarget,
  explorerLayoutAfterReport,
  explorerMountSize,
  isExplorerCollapsed,
  parseExplorerLayout,
  serializeExplorerLayout,
} from "@/lib/editorLayout"
import { opensInViewer, previewKind, viewerForPath, type FileViewer } from "@/lib/editorPreview"
import { planStatusBar, type ImageDimensions, type MediaFacts } from "@/lib/editorStatus"
import { goToEditorSpot, readEditorSpot, type SpotEditor } from "@/lib/editorSpot"
import { DEFAULT_EDITOR_VIEW, type EditorViewState } from "@/lib/routeQuery"
import {
  editorTitleProse,
  standaloneEditorName,
} from "@/lib/standaloneEditorName"
import { performTreeDrop } from "@/lib/editorDrop"
import type { DroppedItems } from "@/lib/editorDrop"
import { nextFileDropToastId } from "@/lib/fileDrop"
import { uploadDroppedFile } from "@/lib/fileDropApi"
import { rowKeyOfTarget } from "@/lib/paneCover"
import { ACTIVE_ROW_RING } from "@/lib/focusRing"
import { cn } from "@/lib/utils"
import { useIsMobile } from "@/hooks/use-mobile"
import { useMenuReason } from "@/hooks/use-menu-reason"
import { EncodingMenuRows } from "@/components/EncodingMenuRows"
import { Spinner } from "@/components/Spinner"
import { EllipsisMenuTrigger } from "@/components/EllipsisMenuTrigger"
import { LanguagePickerList } from "@/components/LanguagePickerList"
import { FailedLoad } from "@/components/ui/retry-button"
import { SearchField } from "@/components/ui/search-field"
import { Popover, PopoverContent } from "@/components/ui/popover"
import { useObjectUrl } from "@/hooks/use-object-url"
import { useSearchPick } from "@/hooks/use-search-pick"
import type { MonacoInstance } from "@/components/CodeEditor"
import { DeleteEntryDialog } from "@/components/DeleteEntryDialog"
import type { DeleteEntryTarget } from "@/components/DeleteEntryDialog"
import { ConfirmReloadFileDialog } from "@/components/ConfirmReloadFileDialog"
import type { ReloadFileTarget } from "@/components/ConfirmReloadFileDialog"
import { EditorIcon } from "@/components/EditorIcon"
import { FileDiskBanner } from "@/components/FileDiskBanner"
import { EncodingNotice } from "@/components/EncodingNotice"
import { EditorReadOnlyBanner } from "@/components/EditorReadOnlyBanner"
import { ExplainedWhenDisabled } from "@/components/ExplainedWhenDisabled"
import {
  editorReadOnlyReason,
  useRowDriverLabel,
  useEditorRootChangeBlock,
} from "@/hooks/use-agent-active-elsewhere"
import {
  ConfirmReopenEncodingDialog,
  type ReopenEncodingTarget,
} from "@/components/ConfirmReopenEncodingDialog"
import { SaveConflictDialog } from "@/components/SaveConflictDialog"
import { useEditorDiffReads } from "@/components/useEditorDiffReads"
import { useEditorFileReads } from "@/components/useEditorFileReads"
import {
  createEditorDiskBannerActions,
  useEditorDiskFreshness,
} from "@/components/useEditorDiskFreshness"
import { useEditorSave } from "@/components/useEditorSave"
import { EditorTabsStrip } from "@/components/EditorTabsStrip"
import {
  EditorStatusBar,
  type StatusBarEditor,
} from "@/components/EditorStatusBar"
import { InlineCode } from "@/components/ui/inline-code"
import { ImageZoomViewer } from "@/components/ImageZoomViewer"
import { MediaPlayer } from "@/components/MediaPlayer"
import { svgIntrinsicSize } from "@/lib/imageZoom"
import { FileStatusIcon } from "@/components/FileStatusIcon"
import { HeaderButton } from "@/components/HeaderButton"
import { ActionButton } from "@/components/ui/action-button"
import { ButtonGroup } from "@/components/ui/button-group"
import { ChunkBoundary } from "@/components/ChunkBoundary"
import { FileTree } from "@/components/FileTree"
import { useFileTreeFreshness } from "@/components/useFileTreeFreshness"
import { FileInfoDialog } from "@/components/FileInfoDialog"
import type { FileInfoTarget } from "@/components/FileInfoDialog"
import { MoveEntryDialog } from "@/components/MoveEntryDialog"
import type { MoveEntryTarget } from "@/components/MoveEntryDialog"
import { NewEntryDialog } from "@/components/NewEntryDialog"
import type { NewEntryTarget } from "@/components/NewEntryDialog"
import { RenameEntryDialog } from "@/components/RenameEntryDialog"
import type { RenameEntryTarget } from "@/components/RenameEntryDialog"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { StartTruncatedText } from "@/components/StartTruncatedText"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
} from "@/components/ui/dropdown-menu"
import { EmptyState, ListLine } from "@/components/ui/empty"
import {
  ResizableHandle,
  ResizablePanel,
  ResizablePanelGroup,
} from "@/components/ui/resizable"
import { ScrollArea } from "@/components/ui/scroll-area"
import {
  closeEditor,
  editorCloseTab,
  editorCloseTabsUnderPath,
  editorConsumeArrival,
  editorOpenFile,
  editorPinTab,
  editorRenameTabPaths,
  editorSetTabDirty,
  editorSetTabMode,
  editorSyncActiveTab,
  editorSyncView,
  leaveStandaloneEditor,
  openEditorCloseTab,
  standaloneEditorHash,
  useDux,
  type ChangesSlice,
} from "@/lib/store"

// Lazy-loaded so Monaco stays off the main bundle; these chunks share
// lib/monacoSetup and load the Monaco runtime once.
const CodeEditor = lazy(() => import("./CodeEditor"))
const DiffViewer = lazy(() => import("./DiffViewer"))
const DiffHeadViewer = lazy(() => import("./DiffHeadViewer"))
// Separate chunk so react-markdown stays off the main bundle and editor open.
const MarkdownPreview = lazy(() => import("./MarkdownPreview"))

// Cap how many results the search list renders so a 1-char query in a huge repo
// can't mount thousands of rows.
const MAX_SEARCH_RESULTS = 300

// localStorage throws when site data is disabled; swallow so the editor still opens.
function readExplorerLayoutRaw(): string | null {
  try {
    return localStorage.getItem(EXPLORER_LAYOUT_KEY)
  } catch {
    return null
  }
}

function writeExplorerLayout(px: number | null, collapsed: boolean): void {
  // Skip until the panel has reported an expanded width.
  if (px === null) return
  try {
    localStorage.setItem(
      EXPLORER_LAYOUT_KEY,
      serializeExplorerLayout({ px, collapsed }),
    )
  } catch {
    // Storage refused; the width lasts for this session only.
  }
}

interface EditorBodyProps {
  root: EditorRoot
  // True when rendered as a full-tab editor rather than inside EditorOverlay.
  standalone?: boolean
}

export function EditorBody({ root, standalone = false }: EditorBodyProps) {
  const { bootstrap, changes, editorFileOpens, editorRoute, editorTarget, editorTabs, spine } =
    useDux()
  // The namespaced key for every per-root map, and the stable dependency for
  // every effect below: the root itself is a fresh object on each render.
  const key = rootKey(root)
  const hasDiff = rootHasDiff(root)
  const changeBlock = useEditorRootChangeBlock(root)
  const driver = useRowDriverLabel(
    root.kind === "terminal" ? { terminalId: root.terminalId } : { sessionId: root.sessionId },
  )
  const writeBlocked =
    changeBlock === null
      ? null
      : editorReadOnlyReason(changeBlock, root.kind === "agent" ? "agent" : "terminal", driver)
  const tabsState = editorTabs[key]
  const tabs = useMemo(() => tabsState?.tabs ?? [], [tabsState])
  const activeTab = tabs.find((t) => t.id === tabsState?.activeId) ?? null
  const {
    mode: activeTabMode,
    path: activeTabPath,
    dirty,
  } = activeTabFacts(activeTab)
  const routeView = editorRouteViewFor(editorRoute, key, activeTab)

  // Kept in component state (not the global store) so keystrokes don't fan out
  // store-wide re-renders; persisted across closes via lib/editorDrafts.ts.
  const [buffers, setBuffers] = useState<Map<string, TabBuffer>>(() =>
    loadRootDrafts(key),
  )
  const activeBuffer = bufferForTab(buffers, activeTab)

  // Write-only mirror; the store prunes drafts on tab close and session delete.
  useEffect(() => {
    storeRootDrafts(key, buffers)
  }, [key, buffers])

  // EditorBody owns Monaco model disposal because it owns tab lifecycle.
  const monacoRef = useRef<MonacoInstance | null>(null)
  // Model disposal diffs by path, not tab id: paths are unique across tabs and
  // preview replacement reuses a tab's id for a new path.
  const prevOpenPathsRef = useRef<Set<string>>(new Set())

  // Latest tabs for async callbacks (save/read) that check tab survival at resolve time.
  const tabsRef = useRef<typeof tabs>(tabs)
  useEffect(() => {
    tabsRef.current = tabs
  })

  // Synced in useLayoutEffect rather than useEffect: a window focus event between
  // commit and passive effects would otherwise read the pre-load buffer.
  const buffersRef = useRef(buffers)
  useLayoutEffect(() => {
    buffersRef.current = buffers
  })

  // Guards async callbacks from updating store state after unmount and reopen.
  const aliveRef = useRef(true)
  useEffect(() => {
    aliveRef.current = true
    return () => {
      aliveRef.current = false
    }
  }, [])

  const [previewOpenTabIds, setPreviewOpenTabIds] = useState<Set<string>>(
    () => new Set(),
  )
  function togglePreview(): void {
    if (!activeTab) return
    const tabId = activeTab.id
    editorSyncView(root, activeTab.path, { preview: !previewOpenTabIds.has(tabId) })
    setPreviewOpenTabIds((prev) => {
      const next = new Set(prev)
      if (next.has(tabId)) next.delete(tabId)
      else next.add(tabId)
      return next
    })
  }

  // Frozen at mount for FileTree's initial reveal (subsequent opens use openPath);
  // useState rather than a ref so it is safe to read during render.
  const [initialPath] = useState(() => editorTarget?.initialPath ?? null)

  // Dialog targets live locally rather than in the store because FileTree is client-owned.
  const [newEntryTarget, setNewEntryTarget] = useState<NewEntryTarget | null>(
    null,
  )
  const [renameEntryTarget, setRenameEntryTarget] =
    useState<RenameEntryTarget | null>(null)
  const [deleteEntryTarget, setDeleteEntryTarget] =
    useState<DeleteEntryTarget | null>(null)
  const [moveEntryTarget, setMoveEntryTarget] =
    useState<MoveEntryTarget | null>(null)
  // Matched by target identity so a later dialog on the same path is not closed.
  const [goneEntryTarget, setGoneEntryTarget] = useState<object | null>(null)
  const entryTargetsRef = useRef<readonly { target: object; path: string }[]>([])
  useEffect(() => {
    entryTargetsRef.current = [
      newEntryTarget && { target: newEntryTarget, path: newEntryTarget.dir },
      renameEntryTarget && { target: renameEntryTarget, path: renameEntryTarget.path },
      moveEntryTarget && { target: moveEntryTarget, path: moveEntryTarget.path },
      deleteEntryTarget && { target: deleteEntryTarget, path: deleteEntryTarget.path },
    ].filter((entry) => entry !== null)
  })
  function handleEntriesGone(gone: string[]): void {
    const hit = entryTargetsRef.current.find(({ path }) =>
      gone.some((left) => isAtOrUnder(path, left)),
    )
    if (hit) setGoneEntryTarget(hit.target)
  }
  // Deliberately omitted from entryTargetsRef: FileInfoDialog closes itself on
  // a 404 from its own info fetch rather than from a tree refetch.
  const [fileInfoTarget, setFileInfoTarget] = useState<FileInfoTarget | null>(
    null,
  )
  const [reloadTarget, setReloadTarget] = useState<ReloadFileTarget | null>(
    null,
  )
  const [reopenTarget, setReopenTarget] =
    useState<ReopenEncodingTarget | null>(null)
  // The fallback notice's dismissals live in a page-session set outside React
  // (lib/editorEncoding.ts); this only makes a dismissal re-render.
  const [, setNoticeDismissals] = useState(0)
  // Nonce-keyed signal to force FileTree to refetch mutated dirs past its cache.
  const [treeRevalidate, setTreeRevalidate] = useState<{
    dirs: string[]
    nonce: number
  } | null>(null)
  const revalidateNonceRef = useRef(0)
  function revalidateDirs(dirs: string[]): void {
    revalidateNonceRef.current += 1
    const nonce = revalidateNonceRef.current
    // Union into any pending batch so rapid mutations before render aren't lost.
    setTreeRevalidate((prev) => unionRevalidateBatch(prev, dirs, nonce))
  }
  const loadedTreeDirsRef = useRef<readonly string[]>([])
  const [searchIndex, setSearchIndex] = useState<string[]>([])
  const [searchLoading, setSearchLoading] = useState(true)
  const [searchTruncated, setSearchTruncated] = useState(false)
  const [search, setSearch] = useState("")
  const [openingEditor, setOpeningEditor] = useState(false)

  // Loaded via effect rather than CodeEditor's onReady so the language picker
  // also works in diff mode, where CodeEditor does not mount.
  const [registeredLanguages, setRegisteredLanguages] = useState<
    RegisteredLanguage[]
  >([])
  // Per-path language overrides; intentionally session-only (not persisted).
  const [languageOverrides, setLanguageOverrides] = useState<
    Map<string, string>
  >(() => new Map())

  // State rather than a ref so EditorStatusBar re-subscribes when the editor mounts.
  const [codeEditor, setCodeEditor] = useState<LiveCodeEditor | null>(null)
  // Tagged with path so a loading image does not display the previous image's size.
  const [imageDims, setImageDims] = useState<ImageDimensions | null>(null)
  // Tagged with path the same way, for the player's length and picture size.
  const [mediaFacts, setMediaFacts] = useState<MediaFacts | null>(null)

  // Persisted in pixels rather than via useDefaultLayout (which stores percentages
  // and yields different widths in overlay vs. standalone); read once at mount.
  const [storedExplorer] = useState(() =>
    parseExplorerLayout(readExplorerLayoutRaw()),
  )
  const isMobile = useIsMobile()
  const startExplorerCollapsed = shouldStartExplorerCollapsed(
    isMobile,
    activeTab !== null,
    storedExplorer?.collapsed,
  )
  // Mount collapsed via defaultLayout so the explorer never flashes open on first paint.
  const mountLayout = editorMountLayout(startExplorerCollapsed)
  const [explorerCollapsed, setExplorerCollapsed] = useState(
    startExplorerCollapsed,
  )
  const explorerPanelRef = useRef<PanelImperativeHandle | null>(null)
  // Passed to panel.resize() instead of panel.expand(), which falls back to
  // minSize when a fresh mount starts collapsed.
  const lastExpandedExplorerPxRef = useRef<number | null>(
    storedExplorer?.px ?? null,
  )
  const bodyRef = useRef<HTMLDivElement | null>(null)
  function toggleExplorer(): void {
    const panel = explorerPanelRef.current
    if (!panel) return
    if (panel.isCollapsed()) {
      panel.resize(
        explorerExpandTarget(
          lastExpandedExplorerPxRef.current,
          isMobile,
          bodyRef.current?.clientWidth ?? 0,
        ),
      )
    } else {
      panel.collapse()
    }
  }

  function fitExplorerToFile(fileOpen: boolean): void {
    const panel = explorerPanelRef.current
    if (!isMobile || !panel || panel.isCollapsed() === fileOpen) return
    if (fileOpen) panel.collapse()
    else toggleExplorer()
  }
  // Keyed on editorFileOpens rather than activeTab so closing a tab doesn't
  // collapse the mobile explorer when a neighbour becomes active.
  const noFileOpen = activeTab === null
  useEffect(() => {
    fitExplorerToFile(!noFileOpen)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [noFileOpen, editorFileOpens, isMobile])

  // Restores desktop explorer state when leaving phone layout; useLayoutEffect
  // runs before onLayoutChanged can persist the phone's collapse state.
  const computerCollapsedRef = useRef(storedExplorer?.collapsed ?? false)
  const wasMobileRef = useRef(isMobile)
  useLayoutEffect(() => {
    const wasMobile = wasMobileRef.current
    wasMobileRef.current = isMobile
    const panel = explorerPanelRef.current
    if (!wasMobile || isMobile || !panel) return
    if (computerCollapsedRef.current) panel.collapse()
    else panel.resize(explorerExpandTarget(lastExpandedExplorerPxRef.current))
  }, [isMobile])

  // On a phone the address says tree or file: Back from a file lands on the
  // tree's address with the file's tab still open, and Forward on the file.
  const routePath =
    editorRoute !== null && rootKey(editorRoute.root) === key ? editorRoute.path : undefined
  const routePathSeenRef = useRef(routePath)
  useEffect(() => {
    if (routePathSeenRef.current === routePath) return
    routePathSeenRef.current = routePath
    if (routePath === undefined) return
    fitExplorerToFile(routePath !== null && !noFileOpen)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [routePath])

  // Fallback if react-resizable-panels ignores defaultLayout on mount; mount-only
  // so later resizes do not re-collapse an explorer the user opened.
  useEffect(() => {
    if (startExplorerCollapsed) explorerPanelRef.current?.collapse()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  // Raster images, video and audio bypass /read (which caps at 5 MiB) and load
  // directly from /raw; SVGs stay text tabs so they can be edited in Monaco.
  const viewer = tabViewer(activeTab)
  const isViewerTab = viewer !== null
  const activePreviewKind = tabPreviewKind(activeTab)
  const fileReady = bufferIsFileReady(activeTab, activeBuffer)
  const binary = readyBufferFlag(fileReady, activeBuffer?.binary)
  const readOnly = readyBufferFlag(fileReady, activeBuffer?.readOnly)
  // Encoding-unwritable files can still be converted; pathReadOnly files cannot save at all.
  const hardReadOnly = readyBufferFlag(fileReady, activeBuffer?.pathReadOnly)
  const encodingUnwritable =
    readOnly && !hardReadOnly && (activeBuffer?.unwritable ?? null) !== null
  const filePreviewReady = previewableFileIsReady(fileReady, binary)
  // Local editors spawn on the server, so they are only offered on local hosts.
  const localAccess = isLocalAccessHost(window.location.hostname)

  const languageTabPath = languagePath(activeTab, isViewerTab)
  useEffect(() => {
    if (languageTabPath === null) return
    let cancelled = false
    void loadRegisteredLanguages()
      .then((languages) => {
        if (!cancelled) setRegisteredLanguages(languages)
      })
      // Monaco failing to load is already fatal for the pane behind us, which
      // reports it; the picker simply does not appear.
      .catch(() => {})
    return () => {
      cancelled = true
    }
  }, [languageTabPath])
  const languageChoices = useMemo(
    () => languagePickerEntries(registeredLanguages),
    [registeredLanguages],
  )
  const activeLanguageOverride = languageOverrideFor(
    languageOverrides,
    languageTabPath,
  )
  const activeLanguageLabel = effectiveLanguageLabel(
    languageOverrides,
    languageTabPath,
    registeredLanguages,
  )
  const showLanguagePicker = hasLanguageChoices(languageTabPath, languageChoices)
  function retargetOverrides(from: string, to: string): void {
    setLanguageOverrides((prev) => retargetLanguageOverrides(prev, from, to))
    encodingChoicesRef.current = retargetLanguageOverrides(
      encodingChoicesRef.current,
      from,
      to,
    )
  }
  const [languageSheetOpen, setLanguageSheetOpen] = useState(false)
  const languageSheetPendingRef = useRef(false)
  const languageSheetKeepsFocusRef = useRef(false)
  const mobileFoldRef = useRef<HTMLButtonElement | null>(null)
  const languageFieldRef = useRef<HTMLInputElement | null>(null)
  // Reset while hidden so switching back to a text file does not reopen the sheet.
  if (!showLanguagePicker && languageSheetOpen) setLanguageSheetOpen(false)
  function pickLanguage(id: string | null): void {
    if (languageTabPath === null) return
    editorSyncView(root, languageTabPath, { language: id })
    setLanguageOverrides((prev) =>
      withLanguageOverride(prev, languageTabPath, id),
    )
  }

  // Null for terminal roots and while a fast session switch still shows the prior slice.
  const slice = changesForRoot(changes, root)

  const changedMap = useMemo(
    () => changedStatusLookup(slice ? [slice.unstaged, slice.staged] : []),
    [slice],
  )

  // Cache the last loaded slice so a refetch or error does not hide the File/Diff
  // switch while the slice is temporarily empty.
  const [loadedChanges, setLoadedChanges] = useState<{
    key: string
    slice: ChangesSliceView
  } | null>(null)
  if (slice?.phase === "loaded" && loadedChanges?.slice !== slice) {
    setLoadedChanges({ key, slice })
  }
  const knownSlice =
    slice === null || slice.phase === "loaded"
      ? slice
      : loadedChanges?.key === key
        ? loadedChanges.slice
        : null
  const knownChanged = useMemo(() => {
    const rows = knownSlice ? [knownSlice.unstaged, knownSlice.staged] : []
    // A renamed file's old path has no row of its own, yet it is a deletion
    // against HEAD.
    const renamedFrom = new Set<string>()
    for (const list of rows) {
      for (const row of list) if (row.renamed_from) renamedFrom.add(row.renamed_from)
    }
    const lookup = changedStatusLookup(rows)
    return (path: string) => lookup.get(path) !== undefined || renamedFrom.has(path)
  }, [knownSlice])
  const contentRef = useRef<HTMLDivElement>(null)
  const showViewSwitch =
    hasDiff &&
    activeTabPath != null &&
    (knownChanged(activeTabPath) || activeTabMode === "diff")

  const openFileSignal = changeSignalFor(slice, activeTabPath)
  const openFileSignalRef = useRef("")
  // The slice as of the last render, for the callbacks that resolve later and
  // need the signal for a path that may not be the active tab's.
  const sliceRef = useRef<ChangesSliceView | null>(slice)
  useEffect(() => {
    sliceRef.current = slice
  })

  // Drop overlapping search-index walks: triggers fire in bursts and one in-flight
  // walk already fetches the latest worktree listing.
  const searchWalkRef = useRef<Promise<void> | null>(null)
  function refreshSearchIndexOnce(): void {
    if (searchWalkRef.current) return
    const walk = refreshSearchIndex().finally(() => {
      if (searchWalkRef.current === walk) searchWalkRef.current = null
    })
    searchWalkRef.current = walk
  }
  const {
    refresh: treeRefresh,
    onRefreshSettled: treeRefreshSettled,
    refreshAllLoadedDirs,
  } = useFileTreeFreshness({
    slice,
    loadedDirsRef: loadedTreeDirsRef,
    activeTabKey: `${activeTab?.id ?? ""}:${activeTab?.path ?? ""}`,
    onRefreshRequested: refreshSearchIndexOnce,
  })

  const { raiseDiskBanner, dismissDiskBanner } =
    createEditorDiskBannerActions(setBuffers)

  // The save's way to read a file again when its answer no longer describes
  // the buffer; filled in once the reader below exists.
  const rereadRef = useRef<((tabId: string, path: string) => void) | null>(null)

  const {
    savingTabId,
    savingPaths,
    saveConflict,
    setSaveConflict,
    writeBuffer,
  } = useEditorSave({
    root,
    tabsRef,
    sliceRef,
    buffersRef,
    aliveRef,
    rereadRef,
    setBuffers,
    raiseDiskBanner,
  })
  const laneOp = useLaneBusy(
    activeTab === null ? null : laneKey(key, activeTab.path),
  )
  const fileBusy = laneOp !== undefined
  const busyEncodingReason = useMenuReason(
    laneOp === undefined ? null : encodingBusyReason(laneOp),
  )
  const readOnlyEncodingReason = useMenuReason(writeBlocked)
  const diffReady = bufferIsDiffReady(activeTab, activeBuffer)
  const diffStale = diffBufferIsStale(diffReady, openFileSignal, activeBuffer)
  const diffPreviewReady = previewableDiffIsReady(diffReady, activeBuffer)
  const canPreview = previewIsAvailable(
    activePreviewKind,
    activeTab,
    diffPreviewReady,
    filePreviewReady,
  )
  const showPreview = previewIsOpen(activeTab, previewOpenTabIds, canPreview)
  const previewContent = contentForPreview(
    activeTab,
    activeBuffer,
    fileReady,
    dirty,
  )
  const isSaving = tabIsSaving(savingTabId, activeTab)
  const shownHead =
    activeTab?.mode === "diff" && diffReady ? activeBuffer?.diffHead : null
  const diffHeadEncoding =
    shownHead && !shownHead.binary
      ? encodingLabel(shownHead.encoding ?? "UTF-8", false)
      : null
  const statusPlan = planStatusBar({
    tab: activeTab === null ? null : { path: activeTab.path, mode: activeTab.mode },
    dirty,
    readOnly,
    image: viewer === "image",
    imageDims,
    media: viewer === "video" || viewer === "audio",
    mediaFacts,
    fileReady,
    binary,
    preview: showPreview,
    diffEditorShown: diffEditorIsShown(activeTab, diffReady, activeBuffer, showPreview),
    size: activeBuffer?.stamp.size ?? null,
    languageAvailable: showLanguagePicker,
    // Include plain UTF-8 so any text file can open the encoding menu from the bar.
    encodingLabel:
      activeBuffer !== undefined
        ? encodingLabel(
            activeBuffer.encoding,
            activeBuffer.bom,
          )
        : null,
    mixedEol: activeBuffer?.mixedEol ?? false,
    eol: activeBuffer?.eol ?? null,
    diffHeadEncodingLabel: diffHeadEncoding,
    readOnlyReason: encodingUnwritable
      ? `This file is read-only: ${encodingLabel(
          activeBuffer?.encoding ?? "UTF-8",
          activeBuffer?.bom ?? false,
        )} can't write it back without changing bytes you didn't touch. Reopen or convert it from the encoding menu.`
      : null,
  })

  // Plain render helper rather than a nested component so React does not remount
  // the pane (and re-mint the SVG blob URL) on every render.
  function renderPreviewPane(path: string) {
    return activePreviewKind === "svg" ? (
      // Rendered via <img> Blob URL, which executes no embedded SVG scripts by spec.
      <SvgPreviewPane draft={previewContent} path={path} />
    ) : (
      <ChunkBoundary area="editor" resetKey={path}>
        <Suspense
          fallback={
            <div className="flex h-full items-center justify-center text-muted-foreground">
              <Spinner size="lg" />
            </div>
          }
        >
          <MarkdownPreview
            content={previewContent}
            root={root}
            path={path}
          />
        </Suspense>
      </ChunkBoundary>
    )
  }

  const filtered = useMemo(() => {
    const needle = search.trim().toLowerCase()
    if (!needle) return []
    return searchIndex
      .filter((f) => f.toLowerCase().includes(needle))
      .slice(0, MAX_SEARCH_RESULTS)
  }, [search, searchIndex])
  const searchPick = useSearchPick({
    query: search,
    // While the index loads the list shows a spinner, not these rows.
    items: searchLoading ? [] : filtered,
    keyOf: (path) => path,
    onPick: (path) => requestOpen(path),
  })

  function refreshSearchIndex(): Promise<void> {
    return fileApi
      .list(root)
      .then((result) => {
        setSearchIndex(result.files)
        setSearchTruncated(result.truncated ?? false)
      })
      .catch((e) => {
        const said = errorNotice(e, "the server did not say why")
        notifyError(
          prose`Could not index this folder's files for search: ${endProse(typeof said === "string" ? [said] : said)}`,
        )
      })
  }

  // Mount-only: EditorBody is keyed by root, so a new root remounts it.
  useEffect(() => {
    refreshSearchIndex().finally(() => setSearchLoading(false))
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  // Per-path chosen encoding kept outside buffers so a rename's fresh read
  // remembers it; retargeted on rename/move and pruned on tab close.
  const encodingChoicesRef = useRef<Map<string, string>>(new Map())
  useEffect(() => {
    for (const buffer of buffers.values()) {
      if (buffer.encodingRequested) {
        encodingChoicesRef.current.set(buffer.path, buffer.encodingRequested)
      }
    }
  }, [buffers])

  // The address's encoding, seeded before the file's first read so that read
  // already asks for it. Declared ahead of the readers, whose effects start it.
  useEffect(() => {
    const encoding = routeView?.encoding ?? null
    if (activeTab === null || encoding === null) return
    encodingChoicesRef.current.set(activeTab.path, encoding)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [routeView, activeTab?.id])

  const { loadFileBuffer, reloadFileInPlace } = useEditorFileReads({
    aliveRef,
    root,
    tabs,
    activeTab,
    activeBuffer,
    tabsRef,
    buffersRef,
    sliceRef,
    encodingChoicesRef,
    setBuffers,
    raiseDiskBanner,
  })

  useEffect(() => {
    rereadRef.current = (tabId, path) =>
      reloadFileInPlace(tabId, path, false, { afterSave: true })
  })

  useEditorDiskFreshness({
    root,
    activeTab,
    activeBuffer,
    openFileSignal,
    slice,
    tabsRef,
    buffersRef,
    sliceRef,
    monacoRef,
    setBuffers,
    raiseDiskBanner,
    reloadFileInPlace,
  })

  const { loadDiffBuffer, refreshDiff, reloadDiffAs } = useEditorDiffReads({
    root,
    tabs,
    activeTab,
    activeBuffer,
    tabsRef,
    buffersRef,
    encodingChoicesRef,
    loadedSignalRef: openFileSignalRef,
    setBuffers,
  })

  // Current view state for a tab; cursor/scroll are read lazily on link activation.
  function localViewFor(tab: EditorTab): EditorViewState {
    return {
      ...DEFAULT_EDITOR_VIEW,
      preview: previewOpenTabIds.has(tab.id),
      language: languageOverrides.get(tab.path) ?? null,
      encoding: buffers.get(tab.id)?.encodingRequested ?? null,
    }
  }

  useEffect(() => {
    editorSyncActiveTab(
      root,
      activeTabMode,
      activeTabPath,
      activeTab === null ? undefined : localViewFor(activeTab),
    )
    // `root` is a fresh object every render, so the KEY is the dependency; a
    // root that keys the same is the same root.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, activeTabMode, activeTabPath])

  useEffect(() => {
    if (activeTab === null || routeView === null) return
    const tabId = activeTab.id
    const preview = routeView?.preview ?? false
    // Synchronous on purpose: the address is the outside truth this state
    // follows, and the setter returns the same set when nothing changes.
    // eslint-disable-next-line react-hooks/set-state-in-effect
    setPreviewOpenTabIds((prev) => {
      if (prev.has(tabId) === preview) return prev
      const next = new Set(prev)
      if (preview) next.add(tabId)
      else next.delete(tabId)
      return next
    })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [routeView, activeTab?.id])
  useEffect(() => {
    if (activeTab === null || routeView === null) return
    const path = activeTab.path
    const language = routeView?.language ?? null
    if (language !== null && registeredLanguages.length === 0) return
    if (language !== null && !registeredLanguages.some((l) => l.id === language)) {
      editorSyncView(root, path, { language: null })
      return
    }
    // Synchronous for the same reason as Preview above.
    // eslint-disable-next-line react-hooks/set-state-in-effect
    setLanguageOverrides((prev) =>
      (prev.get(path) ?? null) === language
        ? prev
        : withLanguageOverride(prev, path, language),
    )
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [routeView, activeTab?.id, registeredLanguages])

  // Reopen a clean tab if the route changes encoding; dirty tabs keep their edits.
  useEffect(() => {
    const encoding = routeView?.encoding ?? null
    if (activeTab === null || encoding === null || activeTab.mode !== "file") return
    if (!fileReady || activeTab.dirty || activeBuffer === undefined) return
    if ((activeBuffer.encodingRequested ?? activeBuffer.encoding) === encoding) return
    reloadFileInPlace(activeTab.id, activeTab.path, true, { encoding })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [routeView, activeTab?.id, fileReady])

  // Sync encoding changes to the route only after mount on the same tab, so a
  // cached buffer's encoding does not overwrite a URL-requested encoding.
  const reportedEncodingRef = useRef<{ tabId: string; encoding: string | null } | null>(
    null,
  )
  const activeEncoding = activeBuffer?.encodingRequested ?? null
  useEffect(() => {
    const prev = reportedEncodingRef.current
    reportedEncodingRef.current =
      activeTab === null ? null : { tabId: activeTab.id, encoding: activeEncoding }
    if (activeTab === null || activeEncoding === null) return
    if (prev?.tabId !== activeTab.id || prev.encoding === activeEncoding) return
    editorSyncView(root, activeTab.path, { encoding: activeEncoding })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeTab?.id, activeEncoding])

  // Jump to the route's line/scroll once after layout, then consume it; object
  // identity deduplicates paired popstate and hashchange deliveries.
  const arrivedViewRef = useRef<EditorViewState | null>(null)
  useEffect(() => {
    const view = routeView
    if (activeTab === null || view === undefined || view === null) return
    if (view.line === null && view.top === null) return
    if (arrivedViewRef.current === view) return
    const path = activeTab.path
    if (isViewerTab || binary || showPreview) {
      arrivedViewRef.current = view
      editorConsumeArrival(root, path)
      return
    }
    const editor = codeEditor
    const monaco = monacoRef.current
    if (!fileReady || editor === null || monaco === null) return
    if (editor.getModel()?.uri.toString() !== monaco.Uri.parse(path).toString()) return
    const go = () => {
      arrivedViewRef.current = view
      goToEditorSpot(editor, view)
      editorConsumeArrival(root, path)
    }
    if (editor.getLayoutInfo().height > 0) {
      go()
      return
    }
    const sub = editor.onDidLayoutChange(() => {
      if (editor.getLayoutInfo().height <= 0) return
      sub.dispose()
      go()
    })
    return () => sub.dispose()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [routeView, activeTab?.id, codeEditor, fileReady, binary, showPreview, isViewerTab])

  // Dispose and prune by the set of open paths so preview replacement and every
  // tab-scoped cache observe the same snapshot.
  useEffect(() => {
    const currentPaths = new Set(tabs.map((t) => t.path))
    const mon = monacoRef.current
    if (mon) {
      for (const p of prevOpenPathsRef.current) {
        if (!currentPaths.has(p)) {
          mon.editor.getModel(mon.Uri.parse(p))?.dispose()
        }
      }
    }
    prevOpenPathsRef.current = currentPaths

    const liveIds = new Set(tabs.map((t) => t.id))
    // Prune caches for closed tabs; prune helpers return the same reference when
    // nothing was dropped, so React bails out when no tab closed.
    // eslint-disable-next-line react-hooks/set-state-in-effect
    setBuffers((prev) => pruneByIds(prev, liveIds))
    setPreviewOpenTabIds((prev) => pruneSetByIds(prev, liveIds))
    setLanguageOverrides((prev) => pruneLanguageOverrides(prev, currentPaths))
    const choices = encodingChoicesRef.current
    for (const path of [...choices.keys()]) {
      if (!currentPaths.has(path)) choices.delete(path)
    }
  }, [tabs])

  // @monaco-editor/react only disposes the active model on unmount; dispose
  // retained models for all other open tabs here.
  useEffect(() => {
    return () => {
      const mon = monacoRef.current
      if (!mon) return
      for (const p of prevOpenPathsRef.current) {
        mon.editor.getModel(mon.Uri.parse(p))?.dispose()
      }
    }
  }, [])

  // Deliberately omits mode so re-clicking an already-open diff tab preserves
  // its mode rather than flipping back to file view.
  function requestOpen(path: string, opts?: { pin?: boolean }): void {
    editorOpenFile(root, path, opts)
    // Picking the file already open changes no tab, and still asks for it.
    fitExplorerToFile(true)
    // Nor does it tell the address, which still names the tree after a Back.
    if (isMobile && routePath === null && activeTab !== null && activeTab.path === path) {
      editorSyncActiveTab(root, activeTab.mode, path, localViewFor(activeTab))
    }
  }

  // Kept current here (an effect, not render) so the diff fetch's late callback
  // stamps the diff with the signal as of load-resolve time.
  useEffect(() => {
    openFileSignalRef.current = openFileSignal
  })

  // Verify path against activeTab and the live buffer so a late onChange from a
  // preview-replaced file cannot overwrite the new file's draft under the same tab id.
  function handleDraftChange(value: string, path: string): void {
    if (!activeTab || activeTab.path !== path) return
    const tabId = activeTab.id
    setBuffers((prev) => {
      const cur = prev.get(tabId)
      if (!cur || cur.path !== path || cur.loadedPath !== path) return prev
      // Monaco can emit onChange programmatically (e.g. stripping a BOM on
      // setValue); ignore echoes while read-only or locked for a reopen/reload.
      if (cur.readOnly || cur.readingLock) return prev
      const next = new Map(prev)
      next.set(tabId, { ...cur, draft: value })
      return next
    })
    const cur = buffers.get(tabId)
    if (cur && cur.path === path && !cur.binary && !cur.readOnly) {
      const newDirty = isBufferDirty({ ...cur, draft: value })
      // Skip no-op dispatches on every keystroke: useDux() fans out store updates
      // to all subscribers and the reducer would allocate a new tabs array.
      if (newDirty !== activeTab.dirty) {
        editorSetTabDirty(root, tabId, newDirty)
      }
      if (shouldPromoteOnEdit(activeTab, newDirty)) editorPinTab(root, tabId)
    }
  }

  function save(): void {
    // A busy file is answered by `writeBuffer`, which says so.
    if (!activeTab || binary || !dirty || writeBlocked !== null) return
    writeBuffer(
      activeTab.id,
      activeTab.path,
      activeBuffer?.draft ?? "",
      bufferSaveEncoding(activeBuffer),
      activeBuffer?.stamp,
    )
  }

  // Unlike save(), allowed on a clean buffer because changing encoding is the edit.
  function saveWithEncoding(choice: SaveEncoding): void {
    if (!activeTab || binary || hardReadOnly || fileBusy || !fileReady) return
    if (!activeBuffer || writeBlocked !== null) return
    if (sameSaveEncoding(choice, bufferReadEncoding(activeBuffer))) return
    // Send draft verbatim; choice.bom alone controls whether a BOM is written.
    writeBuffer(
      activeTab.id,
      activeTab.path,
      activeBuffer.draft,
      choice,
      activeBuffer.stamp,
      true,
    )
  }

  function requestReopen(encoding: string): void {
    // A save in flight would answer for whatever text this replaced it with.
    if (!activeTab || fileBusy) return
    const tabId = activeTab.id
    const path = activeTab.path
    const isDirty = tabsRef.current.find((t) => t.id === tabId)?.dirty ?? false
    if (isDirty) {
      setReopenTarget({
        tabId,
        path,
        encoding,
        label: encodingLabel(encoding, false),
      })
      return
    }
    reloadFileInPlace(tabId, path, true, { encoding })
  }

  function requestReload(tabId: string, path: string): void {
    const isDirty = tabsRef.current.find((t) => t.id === tabId)?.dirty ?? false
    if (!isDirty) {
      reloadFileInPlace(tabId, path, true)
      return
    }
    setReloadTarget({ tabId, path })
  }

  function openInEditorAction(editorKey: string): void {
    if (!activeTab || openingEditor) return
    setOpeningEditor(true)
    fileApi
      .openInEditor(root, activeTab.path, editorKey)
      // "Opening" not "Opened": spawn succeeds without confirming a window appeared.
      .then((editor) => notifySuccess(prose`Opening in ${chip(editor)}…`))
      .catch((e) =>
        notifyError(errorNotice(e, "could not open in editor")),
      )
      .finally(() => setOpeningEditor(false))
  }

  // Guards writes from already-open dialogs or drops that fire after this page
  // loses the row, reporting the refusal locally before calling the server.
  function refusedWhileBlocked(): boolean {
    if (writeBlocked === null) return false
    notifyError(writeBlocked)
    return true
  }

  // Resolves on both success and failure so NewEntryDialog clears its submitting
  // flag while keeping the dialog open for retry on error.
  function handleNewEntrySubmit(name: string): Promise<void> {
    if (!newEntryTarget) return Promise.resolve()
    if (refusedWhileBlocked()) return Promise.resolve()
    const { kind, dir } = newEntryTarget
    const path = joinName(dir, name)
    const create =
      kind === "file"
        ? fileApi.createFile(root, path)
        : fileApi.createDir(root, path)
    return create
      .then(() => {
        setNewEntryTarget(null)
        // No success toast: the new entry appears in the tree (and opens if a file).
        revalidateDirs([dir])
        if (kind === "file") {
          editorOpenFile(root, path, { mode: "file", pin: true })
        }
        return refreshSearchIndex()
      })
      .catch((e) => {
        notifyError(
          errorNotice(
            e,
            `could not create ${kind === "file" ? "file" : "folder"}`,
          ),
        )
      })
  }

  function handleRenameSubmit(newName: string): Promise<void> {
    if (!renameEntryTarget) return Promise.resolve()
    if (refusedWhileBlocked()) return Promise.resolve()
    const from = renameEntryTarget.path
    const to = computeRenameTarget(from, newName)
    return fileApi
      .rename(root, from, to)
      .then(() => {
        setRenameEntryTarget(null)
        // Toast on rename (unlike create): the re-sorted row may scroll out of view.
        notifySuccess(renamedMessage(from, newName))
        editorRenameTabPaths(root, from, to)
        retargetOverrides(from, to)
        revalidateDirs([parentDir(from), parentDir(to)])
        return refreshSearchIndex()
      })
      .catch((e) => {
        notifyError(errorNotice(e, "could not rename"))
      })
  }

  function handleMoveSubmit(destDir: string): Promise<void> {
    if (!moveEntryTarget) return Promise.resolve()
    if (refusedWhileBlocked()) return Promise.resolve()
    return performMove(moveEntryTarget.path, destDir, {
      rename: (from, to) => fileApi.rename(root, from, to),
      clearTarget: () => setMoveEntryTarget(null),
      retargetTabs: (from, to) => {
        editorRenameTabPaths(root, from, to)
        retargetOverrides(from, to)
      },
      revalidateDirs,
      refreshSearchIndex,
      reportSuccess: (message) => notifySuccess(message),
      reportError: (message) => notifyError(message),
    })
  }

  // Closes the dialog immediately; re-checks savingPaths in case a save started concurrently.
  function handleDeleteConfirm(): void {
    const target = deleteEntryTarget
    if (!target || savingPaths.has(target.path)) return
    setDeleteEntryTarget(null)
    if (refusedWhileBlocked()) return
    fileApi
      .remove(root, target.path)
      .then(() => {
        notifySuccess(deletedMessage(target.path, target.isDir))
        editorCloseTabsUnderPath(root, target.path)
        revalidateDirs([parentDir(target.path)])
        return refreshSearchIndex()
      })
      .catch((e) => {
        notifyError(errorNotice(e, "could not delete"))
        // Revalidate on error too: a failed directory delete may have partially succeeded.
        revalidateDirs(
          target.isDir
            ? [parentDir(target.path), target.path]
            : [parentDir(target.path)],
        )
      })
  }

  function handleFilesDropped(dir: string, dropped: DroppedItems): void {
    if (refusedWhileBlocked()) return
    const toastId = nextFileDropToastId()
    void performTreeDrop(dir, dropped, {
      upload: (file, into) =>
        // conn is null because tree drops write files without pasting to a terminal socket.
        uploadDroppedFile(file, {
          pty: rootPtyId(root),
          row: rowKeyOfTarget(root),
          conn: null,
          dir: into,
        }),
      revalidateDirs,
      refreshSearchIndex,
      // Local, not wire: the upload is a fetch this tab awaits, so a
      // stranded spinner means a slow request rather than a quiet server.
      reportBusy: (message) => notifyBusy(message, { id: toastId, origin: "local" }),
      reportFinal: (t) => notify(t.tone, t.prose, { id: toastId, sticky: t.sticky }),
      maxBytes: bootstrap?.file_drop_max_bytes ?? 0,
    })
  }

  const openPath = activeTabPath

  const languagePicker = {
    choices: languageChoices,
    current: activeLanguageOverride,
    onPick: pickLanguage,
    fallbackFocus: () => contentRef.current,
  }

  function encodingMenuItems(): React.ReactNode {
    const inDiff = activeTab?.mode === "diff"
    const current = inDiff
      ? { encoding: activeBuffer?.diffHead?.encoding ?? "UTF-8", bom: false }
      : activeBuffer
        ? bufferReadEncoding(activeBuffer)
        : bufferSaveEncoding(undefined)
    const reopen = (encoding: string) => {
      if (inDiff && activeTab) reloadDiffAs(activeTab.id, activeTab.path, encoding)
      else requestReopen(encoding)
    }
    return (
      <EncodingMenuRows
        busy={busyEncodingReason}
        readOnly={readOnlyEncodingReason}
        fileBusy={fileBusy}
        writeBlocked={writeBlocked !== null}
        canSave={!inDiff && !hardReadOnly}
        current={current}
        onReopen={reopen}
        onSave={saveWithEncoding}
      />
    )
  }

  function localEditorMenuItems(): React.ReactNode {
    return OPEN_IN_EDITORS.map((editor) => (
      <DropdownMenuItem
        key={editor.key}
        onClick={() => openInEditorAction(editor.key)}
      >
        <EditorIcon editorKey={editor.key} />
        {editor.label}
      </DropdownMenuItem>
    ))
  }

  // Move focus to the editor before switching to File when the file is clean,
  // since the switch unmounts immediately and focus would drop to body.
  function chooseFileView() {
    if (!activeTab) return
    if (activeTabPath != null && !knownChanged(activeTabPath)) {
      contentRef.current?.focus()
    }
    editorSetTabMode(root, activeTab.id, "file")
  }

  function renderDesktopViewActions(): React.ReactNode {
    const previewLabel =
      showPreview && activeTab?.mode === "file" ? "Edit" : "Preview"
    return (
      <>
        {activeTab && !isViewerTab && showViewSwitch && (
          <ButtonGroup className="shrink-0 max-md:hidden" aria-label="View mode">
            <SimpleTooltip content="File">
              <HeaderButton
                icon={<FileText />}
                label="File"
                words="wide"
                toggle
                aria-pressed={activeTab.mode === "file"}
                onClick={chooseFileView}
              />
            </SimpleTooltip>
            <SimpleTooltip content="Diff">
              <HeaderButton
                icon={<GitCompare />}
                label="Diff"
                words="wide"
                toggle
                aria-pressed={activeTab.mode === "diff"}
                onClick={() => editorSetTabMode(root, activeTab.id, "diff")}
              />
            </SimpleTooltip>
          </ButtonGroup>
        )}
        {hasDiff && activeTab?.mode === "diff" && diffStale && (
          <SimpleTooltip content="This file changed on disk: reload the diff">
            <HeaderButton
              icon={<CircleAlert />}
              label="Reload"
              words="wide"
              tone="warning"
              hide="phone"
              aria-label="Reload the diff. The file changed on disk"
              onClick={refreshDiff}
            />
          </SimpleTooltip>
        )}
        {canPreview && (
          <SimpleTooltip content={previewLabel}>
            <HeaderButton
              icon={showPreview && activeTab?.mode === "file" ? <Pencil /> : <Eye />}
              label={previewLabel}
              words="wide"
              hide="phone"
              toggle
              aria-pressed={showPreview}
              onClick={togglePreview}
            />
          </SimpleTooltip>
        )}
      </>
    )
  }

  function renderSaveAction(): React.ReactNode {
    if (activeTab?.mode !== "file" || isViewerTab) return null
    // Keep ExplainedWhenDisabled mounted unconditionally so Save does not remount
    // when this page gains or loses the row.
    return (
      <ExplainedWhenDisabled
        disabled={writeBlocked !== null}
        hint={writeBlocked}
        className="rounded-lg"
      >
        <HeaderButton
          primary
          icon={isSaving ? <Spinner size="md" /> : <Save />}
          label="Save"
          disabled={!dirty || fileBusy || readOnly || writeBlocked !== null}
          aria-busy={isSaving}
          onClick={save}
        />
      </ExplainedWhenDisabled>
    )
  }

  function renderMobileActions(): React.ReactNode {
    if (activeTab === null) return null
    return (
      <>
        <DropdownMenu
          onOpenChangeComplete={(open) => {
            if (open || !languageSheetPendingRef.current) return
            languageSheetPendingRef.current = false
            languageFieldRef.current?.focus()
          }}
        >
          <EllipsisMenuTrigger
            ref={mobileFoldRef}
            placement="header"
            phoneOnly
            aria-label="More editor actions"
          />
          <DropdownMenuContent
            align="end"
            // The language sheet takes focus once this menu has closed;
            // handing it back to the trigger first would flash it there.
            finalFocus={() => {
              const keep = languageSheetKeepsFocusRef.current
              languageSheetKeepsFocusRef.current = false
              return !keep
            }}
          >
            {!isViewerTab && showViewSwitch && (
              <>
                <DropdownMenuItem
                  aria-current={activeTab.mode === "file" ? "true" : undefined}
                  onClick={chooseFileView}
                >
                  <FileText />
                  File view
                  {activeTab.mode === "file" && <Check className="ml-auto" />}
                </DropdownMenuItem>
                <DropdownMenuItem
                  aria-current={activeTab.mode === "diff" ? "true" : undefined}
                  onClick={() => editorSetTabMode(root, activeTab.id, "diff")}
                >
                  <GitCompare />
                  Diff view
                  {activeTab.mode === "diff" && <Check className="ml-auto" />}
                </DropdownMenuItem>
              </>
            )}
            {hasDiff && activeTab.mode === "diff" && diffStale && (
              <DropdownMenuItem onClick={refreshDiff}>
                <CircleAlert />
                Reload diff
              </DropdownMenuItem>
            )}
            {canPreview && (
              <DropdownMenuItem onClick={togglePreview}>
                {showPreview && activeTab.mode === "file" ? <Pencil /> : <Eye />}
                {showPreview ? "Hide preview" : "Show preview"}
              </DropdownMenuItem>
            )}
            {showLanguagePicker && (
              // Opens the searchable sheet below rather than a submenu: a
              // search field inside a menu fights its typeahead and focus.
              <DropdownMenuItem
                // Defer focusing the sheet's search input until the menu finishes
                // closing, since a modal menu traps focus while open.
                onClick={() => {
                  languageSheetPendingRef.current = true
                  languageSheetKeepsFocusRef.current = true
                  setLanguageSheetOpen(true)
                }}
              >
                <Code2 />
                {activeLanguageLabel}…
              </DropdownMenuItem>
            )}
            {localAccess && (
              <DropdownMenuSub>
                <DropdownMenuSubTrigger disabled={openingEditor}>
                  <Laptop />
                  Open local editor
                </DropdownMenuSubTrigger>
                <DropdownMenuSubContent>
                  {localEditorMenuItems()}
                </DropdownMenuSubContent>
              </DropdownMenuSub>
            )}
          </DropdownMenuContent>
        </DropdownMenu>
        {showLanguagePicker && (
          <Popover open={languageSheetOpen} onOpenChange={setLanguageSheetOpen}>
            <PopoverContent
              // No PopoverTrigger of its own: anchor and return focus to the mobile fold.
              finalFocus={mobileFoldRef}
              anchor={mobileFoldRef}
              aria-label="Syntax language"
              initialFocus={languageFieldRef}
              className={
                isMobile
                  ? "flex flex-col overflow-hidden p-0 pb-[max(env(safe-area-inset-bottom),0.25rem)]"
                  : "w-64 p-0"
              }
            >
              <LanguagePickerList
                choices={languagePicker.choices}
                current={languagePicker.current}
                fieldRef={languageFieldRef}
                onPick={(id) => {
                  pickLanguage(id)
                  setLanguageSheetOpen(false)
                }}
              />
            </PopoverContent>
          </Popover>
        )}
      </>
    )
  }

  // Cursor/scroll are read lazily on link interaction and written straight to
  // href so cursor movement triggers no React renders.
  function newTabHash(withSpot: boolean): string {
    if (activeTab === null) return standaloneEditorHash(root)
    const spot =
      withSpot && activeTab.mode === "file" && !showPreview && codeEditor !== null
        ? readEditorSpot(codeEditor)
        : { line: null, top: null }
    return standaloneEditorHash(root, {
      mode: activeTab.mode,
      path: activeTab.path,
      view: { ...localViewFor(activeTab), ...spot },
    })
  }
  function takeNewTabLink(event: React.SyntheticEvent<HTMLAnchorElement>): void {
    event.currentTarget.setAttribute("href", newTabHash(true))
  }
  function noteUnsavedStayHere(): void {
    if (activeTab === null || !activeTab.dirty) return
    notifyInfo(
      prose`The new tab opened ${chip(activeTab.path)} as it is saved on disk. Your unsaved edits are only in this tab.`,
    )
  }

  function renderStandaloneActions(): React.ReactNode {
    if (standalone) return null
    return (
      <>
        <SimpleTooltip content="Open in new tab">
          <HeaderButton
            icon={<ExternalLink />}
            label="Open in new tab"
            words="wide"
            render={
              <a
                href={newTabHash(false)}
                target="_blank"
                rel={EDITOR_TAB_REL}
                onPointerDown={takeNewTabLink}
                onContextMenu={takeNewTabLink}
                onFocus={takeNewTabLink}
                onKeyDown={takeNewTabLink}
                onClick={noteUnsavedStayHere}
                onAuxClick={(event) => {
                  if (event.button === 1) noteUnsavedStayHere()
                }}
              />
            }
          />
        </SimpleTooltip>
        <SimpleTooltip content="Close">
          <HeaderButton
            icon={<X />}
            label="Close"
            words="wide"
            onClick={() => closeEditor()}
          />
        </SimpleTooltip>
      </>
    )
  }

  function renderRootTitle(): React.ReactNode {
    const named = standaloneEditorName(root, spine)
    const Glyph = named.glyph === "terminal" ? SquareTerminal : FileCode2
    const [lead, ...rest] = editorTitleProse(named)
    return (
      <>
        <Glyph className="size-4 shrink-0 text-muted-foreground max-md:hidden" />
        <div className="flex min-w-0 flex-1 items-center gap-1.5 max-md:flex-col max-md:items-start max-md:gap-0.5">
          <span className="shrink-0 text-sm text-muted-foreground max-md:text-xs">
            {typeof lead === "string" ? lead.trim() : null}
          </span>
          <div className="flex min-w-0 max-w-full items-center gap-1.5 text-sm">
            {rest.map((segment, index) =>
              typeof segment === "string" ? (
                <span key={index} className="shrink-0 text-muted-foreground">
                  {segment.trim()}
                </span>
              ) : (
                <InlineCode
                  key={index}
                  className={cn(
                    "min-w-0 truncate whitespace-nowrap",
                    // The owner gives way faster than the terminal's own name.
                    rest.slice(0, index).some((s) => typeof s !== "string") &&
                      "shrink-[4]",
                  )}
                >
                  {segment.name}
                </InlineCode>
              ),
            )}
          </div>
        </div>
      </>
    )
  }

  function renderHeader(): React.ReactNode {
    return (
      <>
        {/* Fixed border-box heights prevent shift as controls come and go:
            32px/40px HeaderButton + 16px py-2 + 1px border-b = 49px (12.25) / 57px (14.25). */}
      <div
        data-toast-clear
        className="flex min-h-12.25 items-center gap-2 pointer-coarse:min-h-14.25 border-b px-3 py-2"
      >
        {standalone && (
          // Ghost rather than outline: navigation, not a file action. Pushes the
          // target route instead of history.back(), which is empty in a new tab.
          <div className="shrink-0 md:hidden">
            <ActionButton
              purpose="quiet"
              size="xl"
              icon={ChevronLeft}
              iconOnly
              onClick={() => leaveStandaloneEditor(root)}
            >
              Back
            </ActionButton>
          </div>
        )}
        <SimpleTooltip
          content={
            explorerCollapsed ? "Show the file explorer" : "Hide the file explorer"
          }
        >
          <HeaderButton
            icon={explorerCollapsed ? <PanelLeftOpen /> : <PanelLeftClose />}
            aria-label={
              explorerCollapsed
                ? "Show the file explorer"
                : "Hide the file explorer"
            }
            // No aria-pressed: the changing Hide/Show label already carries state,
            // and combining both is contradictory for assistive tech.
            onClick={toggleExplorer}
          />
        </SimpleTooltip>
        {renderRootTitle()}
        {/* Rendered directly in the header row without a wrapper so CSS-hidden
            groups (like the phone-only menu on desktop) do not leave an extra gap. */}
        {renderDesktopViewActions()}
        {renderSaveAction()}
        {renderMobileActions()}
        {renderStandaloneActions()}
      </div>
      </>
    )
  }

  function renderWorkspace(): React.ReactNode {
    return (
      <>
        {writeBlocked !== null && <EditorReadOnlyBanner reason={writeBlocked} />}
        <EditorTabsStrip root={root} />

      <div ref={bodyRef} className="min-h-0 flex-1">
        <ResizablePanelGroup
          orientation="horizontal"
          id={EDITOR_LAYOUT_ID}
          defaultLayout={mountLayout}
          // Layout reports percentages only; read expanded width in pixels from
          // the panel ref for persistence.
          onLayoutChanged={(layout) => {
            const collapsed = isExplorerCollapsed(layout)
            setExplorerCollapsed(collapsed)
            const remembered = explorerLayoutAfterReport(
              isMobile,
              collapsed,
              explorerPanelRef.current?.getSize().inPixels,
              lastExpandedExplorerPxRef.current,
            )
            if (remembered === null) return
            computerCollapsedRef.current = remembered.collapsed
            lastExpandedExplorerPxRef.current = remembered.px
            writeExplorerLayout(remembered.px, remembered.collapsed)
          }}
          className="size-full"
        >
          {/* Inline overflow:hidden overrides the library's inline overflow:auto
              so each pane owns its own scrolling without nested scrollbars. */}
          <ResizablePanel
            id={EXPLORER_PANEL_ID}
            panelRef={explorerPanelRef}
            defaultSize={explorerMountSize(storedExplorer)}
            minSize={EXPLORER_MIN_SIZE_PROP}
            groupResizeBehavior="preserve-pixel-size"
            style={{ overflow: "hidden" }}
            collapsible
          >
            {/* inert while folded: the panel collapses to 0px with children still
                mounted, so without it their controls remain Tab stops. */}
            <div className="flex h-full min-w-0 flex-col" inert={explorerCollapsed}>
              {/* pointer-coarse:pr-2.5 keeps the explorer menu clear of the
                  ResizableHandle's 10px touch band on the right edge. */}
              <div data-toast-clear className="flex items-center gap-2 border-b p-2 pointer-coarse:pr-2.5">
                <SearchField
                  value={search}
                  onChange={setSearch}
                  label="Search files"
                  placeholder="Search files…"
                  {...searchPick.fieldProps}
                />
                {/* Keep wrapper mounted so the button does not remount on row ownership changes. */}
                <ExplainedWhenDisabled
                  disabled={writeBlocked !== null}
                  hint={writeBlocked ?? "New file"}
                  className="rounded-md"
                >
                  <ActionButton
                    purpose="quiet"
                    size="sm"
                    icon={FilePlus}
                    iconOnly
                    disabled={writeBlocked !== null}
                    onClick={() => setNewEntryTarget({ kind: "file", dir: "" })}
                  >
                    New file
                  </ActionButton>
                </ExplainedWhenDisabled>
                <DropdownMenu>
                  <EllipsisMenuTrigger
                    placement="toolbar"
                    aria-label="Explorer actions"
                  />
                  <DropdownMenuContent align="end">
                    <DropdownMenuItem onClick={refreshAllLoadedDirs}>
                      <RefreshCw />
                      Refresh files
                    </DropdownMenuItem>
                  </DropdownMenuContent>
                </DropdownMenu>
              </div>
              {/* ScrollArea wraps only search results; FileTree owns its own
                  ScrollArea so virtualization can measure its viewport. */}
              {search.trim() ? (
                <ScrollArea className="min-h-0 flex-1">
                  <div className="p-1">
                    {searchLoading ? (
                      <ListLine>
                        <Spinner size="md" tone="muted" />
                      </ListLine>
                    ) : filtered.length === 0 ? (
                      <EmptyState size="compact" title="No files match." />
                    ) : (
                      <>
                        {filtered.map((p) => (
                          <button
                            key={p}
                            id={searchPick.rowId(p)}
                            type="button"
                            onClick={() => requestOpen(p)}
                            className={cn(
                              // 32px touch height matching FileTree rows; a missed tap only
                              // opens a neighbouring file (non-destructive).
                              "flex w-full items-center gap-1.5 rounded px-1 py-1 hover:bg-muted max-md:min-h-8 pointer-coarse:min-h-8",
                              p === openPath && "bg-muted",
                              p === searchPick.activeKey && ACTIVE_ROW_RING,
                            )}
                          >
                            {changedMap.get(p) && (
                              <FileStatusIcon status={changedMap.get(p)!} />
                            )}
                            <StartTruncatedText
                              text={p}
                              className="flex-1 font-mono text-sm"
                              matches={matchCharRanges(p, [
                                search.trim().toLowerCase(),
                              ])}
                            />
                          </button>
                        ))}
                        {searchTruncated && (
                          <p className="px-1 py-2 text-xs text-muted-foreground">
                            The search index was capped, so results may be
                            incomplete.
                          </p>
                        )}
                      </>
                    )}
                  </div>
                </ScrollArea>
              ) : (
                <FileTree
                  root={root}
                  openPath={openPath}
                  changed={changedMap}
                  initialPath={initialPath}
                  onOpen={requestOpen}
                  onNewFile={(dir) => setNewEntryTarget({ kind: "file", dir })}
                  onNewFolder={(dir) => setNewEntryTarget({ kind: "folder", dir })}
                  onRename={(path, isDir) =>
                    setRenameEntryTarget({ path, isDir })
                  }
                  onMove={(path, isDir) => setMoveEntryTarget({ path, isDir })}
                  onInfo={(path) => setFileInfoTarget({ path })}
                  onDelete={(path, isDir) =>
                    setDeleteEntryTarget({ path, isDir })
                  }
                  revalidate={treeRevalidate}
                  refresh={treeRefresh}
                  onRefreshSettled={treeRefreshSettled}
                  onEntriesGone={handleEntriesGone}
                  onLoadedDirsChange={(dirs) => {
                    loadedTreeDirsRef.current = dirs
                  }}
                  // Default disabled while bootstrap loads or when an older server omits the field.
                  fileDropEnabled={(bootstrap?.file_drop_max_bytes ?? 0) > 0}
                  onFilesDropped={handleFilesDropped}
                  writeBlocked={writeBlocked}
                />
              )}
            </div>
          </ResizablePanel>
          <ResizableHandle aria-label="Resize file list" />
          <ResizablePanel
            id={EDITOR_CONTENT_PANEL_ID}
            minSize={EDITOR_CONTENT_MIN_SIZE_PROP}
            style={{ overflow: "hidden" }}
          >
            <div className="relative flex h-full min-w-0 flex-col">
              {/* File mode only; diff mode surfaces staleness via the header Reload button. */}
              {activeTab !== null &&
                activeTab.mode === "file" &&
                !isBufferStale(activeBuffer, activeTab.path) && (
                  <FileDiskBanner
                    busy={fileBusy}
                    inDialog={!standalone}
                    state={activeBuffer?.diskState ?? "fresh"}
                    path={activeTab.path}
                    dirty={dirty}
                    onReload={() => requestReload(activeTab.id, activeTab.path)}
                    onDismiss={() =>
                      dismissDiskBanner(activeTab.id, activeTab.path)
                    }
                    // Confirm when dirty: the file is gone on disk, so this buffer is the only copy.
                    onCloseTab={() => {
                      if (dirty) openEditorCloseTab(root, activeTab.id)
                      else editorCloseTab(root, activeTab.id)
                    }}
                  />
                )}
              {activeTab !== null &&
                activeTab.mode === "file" &&
                fileReady &&
                !binary &&
                activeBuffer !== undefined &&
                encodingNotices(
                  activeTab.path,
                  activeBuffer,
                  (kind) =>
                  noticeDismissed(key, activeTab.path, kind),
                ).map((notice) => (
                  <EncodingNotice
                    key={notice.kind}
                    notice={notice}
                    onDismiss={() => {
                      dismissNotice(key, activeTab.path, notice.kind)
                      setNoticeDismissals((n) => n + 1)
                    }}
                  />
                ))}
              <div
                ref={contentRef}
                tabIndex={-1}
                className="relative min-h-0 flex-1 outline-none"
              >
                <EditorContentPane
                  root={root}
                  tab={activeTab}
                  buffer={activeBuffer}
                  viewer={viewer}
                  fileReady={fileReady}
                  binary={binary}
                  diffReady={diffReady}
                  preview={showPreview}
                  language={activeLanguageOverride}
                  renderPreview={renderPreviewPane}
                  onRetryFile={loadFileBuffer}
                  onRetryDiff={loadDiffBuffer}
                  onDraftChange={handleDraftChange}
                  onSave={save}
                  onMonacoReady={(monaco) => {
                    monacoRef.current = monaco
                  }}
                  onEditorChange={setCodeEditor}
                  onImageDims={setImageDims}
                  onMediaFacts={setMediaFacts}
                  writeBlocked={writeBlocked}
                />
              </div>
            </div>
          </ResizablePanel>
        </ResizablePanelGroup>
        </div>
        <EditorStatusBar
          plan={statusPlan}
          editor={codeEditor}
          inDialog={!standalone}
          languageLabel={activeLanguageLabel}
          languagePicker={languagePicker}
          encodingItems={encodingMenuItems()}
          localEditor={
            localAccess && activeTab !== null
              ? { items: localEditorMenuItems(), opening: openingEditor }
              : null
          }
        />
      </>
    )
  }

  function renderDialogs(): React.ReactNode {
    return (
      <>
      <NewEntryDialog
        target={newEntryTarget}
        writeBlocked={writeBlocked}
        vanished={newEntryTarget === goneEntryTarget}
        onClose={() => setNewEntryTarget(null)}
        onSubmit={handleNewEntrySubmit}
      />
      <RenameEntryDialog
        target={renameEntryTarget}
        writeBlocked={writeBlocked}
        isDirty={
          renameEntryTarget !== null &&
          hasDirtyUnderPath(
            tabsState ?? { tabs: [], activeId: null },
            renameEntryTarget.path,
          )
        }
        vanished={renameEntryTarget === goneEntryTarget}
        onClose={() => setRenameEntryTarget(null)}
        onSubmit={handleRenameSubmit}
      />
      <MoveEntryDialog
        root={root}
        target={moveEntryTarget}
        writeBlocked={writeBlocked}
        isDirty={
          moveEntryTarget !== null &&
          hasDirtyUnderPath(
            tabsState ?? { tabs: [], activeId: null },
            moveEntryTarget.path,
          )
        }
        vanished={moveEntryTarget === goneEntryTarget}
        onClose={() => setMoveEntryTarget(null)}
        onSubmit={handleMoveSubmit}
      />
      <FileInfoDialog
        root={root}
        target={fileInfoTarget}
        onClose={() => setFileInfoTarget(null)}
      />
      <ConfirmReloadFileDialog
        target={reloadTarget}
        present={
          reloadTarget !== null &&
          (tabs.find((t) => t.id === reloadTarget.tabId)?.dirty ?? false) &&
          buffers.get(reloadTarget.tabId)?.diskState === "changed"
        }
        onClose={() => setReloadTarget(null)}
        onConfirm={() => {
          reloadFileInPlace(reloadTarget!.tabId, reloadTarget!.path, true)
          setReloadTarget(null)
        }}
      />
      {/* Clears target directly when its tab closes (no separate present predicate). */}
      <SaveConflictDialog
        busy={fileBusy}
        writeBlocked={writeBlocked}
        target={
          saveConflict !== null &&
          tabs.some((t) => t.id === saveConflict.tabId)
            ? saveConflict
            : null
        }
        onClose={() => setSaveConflict(null)}
        onOverwrite={() => {
          const target = saveConflict!
          setSaveConflict(null)
          if (refusedWhileBlocked()) return
          // No token: the whole meaning of Overwrite is to save without the
          // guard, and the body is the one the refused save carried.
          writeBuffer(target.tabId, target.path, target.body, target.encoding)
        }}
        onReload={() => {
          const target = saveConflict!
          setSaveConflict(null)
          requestReload(target.tabId, target.path)
        }}
      />
      <ConfirmReopenEncodingDialog
        target={reopenTarget}
        present={
          reopenTarget !== null &&
          (tabs.find((t) => t.id === reopenTarget.tabId)?.dirty ?? false)
        }
        onClose={() => setReopenTarget(null)}
        onConfirm={() => {
          const target = reopenTarget!
          setReopenTarget(null)
          reloadFileInPlace(target.tabId, target.path, true, {
            encoding: target.encoding,
          })
        }}
      />
      <DeleteEntryDialog
        target={deleteEntryTarget}
        writeBlocked={writeBlocked}
        blockedBySave={
          deleteEntryTarget !== null && savingPaths.has(deleteEntryTarget.path)
        }
        vanished={deleteEntryTarget === goneEntryTarget}
        onClose={() => setDeleteEntryTarget(null)}
        onConfirm={handleDeleteConfirm}
      />
      </>
    )
  }

  return (
    <>
      {renderHeader()}
      {renderWorkspace()}
      {renderDialogs()}
    </>
  )
}

interface ActiveTabFacts {
  mode: EditorTab["mode"]
  path: string | null
  dirty: boolean
}

function activeTabFacts(tab: EditorTab | null): ActiveTabFacts {
  return {
    mode: tab?.mode ?? "file",
    path: tab?.path ?? null,
    dirty: tab?.dirty ?? false,
  }
}

function bufferForTab(
  buffers: ReadonlyMap<string, TabBuffer>,
  tab: EditorTab | null,
): TabBuffer | undefined {
  return tab === null ? undefined : buffers.get(tab.id)
}

function shouldStartExplorerCollapsed(
  phone: boolean,
  fileOpen: boolean,
  stored: boolean | undefined,
): boolean {
  return phone ? fileOpen : (stored ?? false)
}

function tabViewer(tab: EditorTab | null): FileViewer | null {
  return tab === null ? null : viewerForPath(tab.path)
}

function tabPreviewKind(tab: EditorTab | null): ReturnType<typeof previewKind> {
  return tab === null ? null : previewKind(tab.path)
}

function bufferIsFileReady(
  tab: EditorTab | null,
  buffer: TabBuffer | undefined,
): boolean {
  return (
    tab !== null &&
    buffer !== undefined &&
    !isBufferStale(buffer, tab.path) &&
    buffer.loadedPath === tab.path
  )
}

function readyBufferFlag(ready: boolean, flag: boolean | undefined): boolean {
  return ready ? (flag ?? false) : false
}

function previewableFileIsReady(ready: boolean, binary: boolean): boolean {
  return ready && !binary
}

function languagePath(tab: EditorTab | null, inViewer: boolean): string | null {
  return tab !== null && !inViewer ? tab.path : null
}

function hasLanguageChoices(
  path: string | null,
  choices: readonly unknown[],
): boolean {
  return path !== null && choices.length > 0
}

function changesForRoot(
  changes: ChangesSlice,
  root: EditorRoot,
): ChangesSliceView | null {
  return changes.sessionId === rootSessionId(root) ? changes : null
}

function bufferIsDiffReady(
  tab: EditorTab | null,
  buffer: TabBuffer | undefined,
): boolean {
  return (
    tab !== null &&
    buffer !== undefined &&
    !isBufferStale(buffer, tab.path) &&
    buffer.diffLoadedPath === tab.path
  )
}

function diffBufferIsStale(
  ready: boolean,
  signal: string,
  buffer: TabBuffer | undefined,
): boolean {
  return ready && signal !== (buffer?.diffLoadedSignal ?? "")
}

function previewableDiffIsReady(
  ready: boolean,
  buffer: TabBuffer | undefined,
): boolean {
  // A head answer has no working-copy side to preview from, so a markdown file
  // past the ceiling gets the patch rather than a preview of nothing.
  return ready && !(buffer?.diff?.binary ?? false) && !buffer?.diffHead
}

function diffEditorIsShown(
  tab: EditorTab | null,
  diffReady: boolean,
  buffer: TabBuffer | undefined,
  preview: boolean,
): boolean {
  return (
    tab?.mode === "diff" &&
    !opensInViewer(tab.path) &&
    diffReady &&
    !buffer?.diffHead &&
    !(buffer?.diff?.binary ?? false) &&
    !preview
  )
}

type LiveCodeModel = NonNullable<ReturnType<StatusBarEditor["getModel"]>> & {
  uri: { toString(): string }
  getLineCount(): number
}
type LiveCodeEditor = Omit<StatusBarEditor, "getModel"> &
  Omit<SpotEditor, "getModel"> & {
    getModel(): LiveCodeModel | null
    getLayoutInfo(): { height: number }
    onDidLayoutChange(listener: () => void): { dispose(): void }
  }

// Returns null when the route points elsewhere, undefined when it matches this
// tab with no view params, or the route's view state.
function editorRouteViewFor(
  route: { root: EditorRoot; mode: string; path: string | null; view?: EditorViewState } | null,
  key: string,
  tab: EditorTab | null,
): EditorViewState | undefined | null {
  if (route === null || tab === null || rootKey(route.root) !== key) return null
  if (route.path !== tab.path || route.mode !== tab.mode) return null
  return route.view
}

function previewIsAvailable(
  kind: ReturnType<typeof previewKind>,
  tab: EditorTab | null,
  diffReady: boolean,
  fileReady: boolean,
): boolean {
  return kind !== null && (tab?.mode === "diff" ? diffReady : fileReady)
}

function previewIsOpen(
  tab: EditorTab | null,
  openTabIds: ReadonlySet<string>,
  available: boolean,
): boolean {
  return tab !== null && openTabIds.has(tab.id) && available
}

function contentForPreview(
  tab: EditorTab | null,
  buffer: TabBuffer | undefined,
  fileReady: boolean,
  dirty: boolean,
): string {
  if (tab?.mode === "diff" && !(fileReady && dirty)) {
    return buffer?.diff?.modified ?? ""
  }
  return buffer?.draft ?? ""
}

function tabIsSaving(savingTabId: string | null, tab: EditorTab | null): boolean {
  return savingTabId !== null && savingTabId === tab?.id
}

interface EditorContentPaneProps {
  root: EditorRoot
  tab: EditorTab | null
  buffer: TabBuffer | undefined
  viewer: FileViewer | null
  fileReady: boolean
  binary: boolean
  diffReady: boolean
  preview: boolean
  language: string | undefined
  renderPreview: (path: string) => React.ReactNode
  onRetryFile: (tabId: string, path: string) => void
  onRetryDiff: (tabId: string, path: string) => void
  onDraftChange: (value: string, path: string) => void
  onSave: () => void
  onMonacoReady: (monaco: MonacoInstance) => void
  onEditorChange: (editor: LiveCodeEditor | null) => void
  onImageDims: (dims: ImageDimensions | null) => void
  onMediaFacts: (facts: MediaFacts | null) => void
  writeBlocked: string | null
}

// Exported for its test.
export function EditorContentPane(props: EditorContentPaneProps) {
  const { root, tab, viewer, onImageDims, onMediaFacts } = props
  if (tab === null) {
    return (
      <div className="flex h-full items-center justify-center">
        <EmptyState size="compact" title="Select a file from the tree to view or edit it." />
      </div>
    )
  }
  // Images, video and audio have no text buffer and win even if stale state says "diff".
  if (viewer === "video" || viewer === "audio") {
    return (
      <MediaPlayer
        key={tab.path}
        src={fileApi.rawUrl(root, tab.path)}
        path={tab.path}
        kind={viewer}
        onFacts={onMediaFacts}
      />
    )
  }
  if (viewer === "image") {
    return (
      <ImagePreviewPane
        key={tab.path}
        src={fileApi.rawUrl(root, tab.path)}
        path={tab.path}
        onDims={onImageDims}
      />
    )
  }
  if (tab.mode === "diff") return <DiffContentPane {...props} tab={tab} />
  return <FileContentPane {...props} tab={tab} />
}

interface ActiveEditorContentProps extends EditorContentPaneProps {
  tab: EditorTab
}

function DiffContentPane({
  tab,
  buffer,
  diffReady,
  preview,
  language,
  renderPreview,
  onRetryDiff,
}: ActiveEditorContentProps) {
  if (buffer?.diffError && !isBufferStale(buffer, tab.path)) {
    return (
      <ErrorPane
        message={buffer.diffError}
        onRetry={() => onRetryDiff(tab.id, tab.path)}
      />
    )
  }
  if (!diffReady) return <LoadingPane />
  // Past the size ceiling the server answers with the head of git's own patch
  // instead of two sides, so there is nothing here for the diff editor to do.
  const diffHead = buffer?.diffHead
  if (diffHead) {
    if (diffHead.binary) {
      return (
        <CenteredPane>
          This file is binary, so it can&rsquo;t be diffed here.
        </CenteredPane>
      )
    }
    return (
      <ChunkBoundary area="editor" resetKey={tab.path}>
        <Suspense fallback={<LoadingPane />}>
          <DiffHeadViewer
            text={diffHead.text}
            banner={diffHeadBanner(diffHead)}
          />
        </Suspense>
      </ChunkBoundary>
    )
  }
  if (buffer?.diff?.binary) {
    return (
      <CenteredPane>
        This file is binary, so it can&rsquo;t be diffed here.
      </CenteredPane>
    )
  }
  if (preview) return <>{renderPreview(tab.path)}</>

  const diff = buffer?.diff
  const allDelete = diff !== null && diff !== undefined && isAllDeleteDiff(diff)
  return (
    <div className={allDelete ? "dux-diff-all-delete h-full" : "h-full"}>
      <ChunkBoundary area="editor" resetKey={tab.path}>
        <Suspense fallback={<LoadingPane />}>
          <DiffViewer
            path={tab.path}
            language={language}
            original={diff?.original ?? ""}
            modified={diff?.modified ?? ""}
            allDelete={allDelete}
          />
        </Suspense>
      </ChunkBoundary>
    </div>
  )
}

function FileContentPane({
  tab,
  buffer,
  fileReady,
  binary,
  preview,
  language,
  renderPreview,
  onRetryFile,
  onDraftChange,
  onSave,
  onMonacoReady,
  onEditorChange,
  writeBlocked,
}: ActiveEditorContentProps) {
  if (buffer?.fileError && !isBufferStale(buffer, tab.path)) {
    return (
      <ErrorPane
        message={buffer.fileError}
        onRetry={() => onRetryFile(tab.id, tab.path)}
      />
    )
  }
  if (!fileReady) return <LoadingPane />
  if (binary) {
    return (
      <CenteredPane>
        This file is binary, so it can&rsquo;t be edited here.
      </CenteredPane>
    )
  }
  if (preview) return <>{renderPreview(tab.path)}</>
  // Keyed by path rather than tab.id so a preview-replaced tab resets its boundary.
  return (
    <ChunkBoundary area="editor" resetKey={tab.path}>
      <Suspense fallback={<LoadingPane />}>
        <CodeEditor
          path={tab.path}
          language={language}
          value={buffer?.draft ?? ""}
          onChange={onDraftChange}
          onSave={onSave}
          onReady={onMonacoReady}
          onEditorChange={onEditorChange}
          // A read that names the file's style hands the text over in LF
          // (see `editorTextOf`); an older server names none.
          lfText={(buffer?.eol ?? null) !== null}
          readOnly={
            (buffer?.readOnly ?? false) ||
            (buffer?.readingLock ?? null) !== null ||
            writeBlocked !== null
          }
          readOnlyReason={readOnlyReasonOf(buffer) ?? writeBlocked ?? undefined}
        />
      </Suspense>
    </ChunkBoundary>
  )
}

function LoadingPane() {
  return (
    <div className="flex h-full items-center justify-center text-muted-foreground">
      <Spinner size="lg" />
    </div>
  )
}

function CenteredPane({ children }: { children: React.ReactNode }) {
  return (
    <div className="flex h-full items-center justify-center px-4 text-center text-sm text-muted-foreground">
      {children}
    </div>
  )
}

function ErrorPane({
  message,
  onRetry,
}: {
  message: Notice
  onRetry: () => void
}) {
  return (
    <FailedLoad
      layout="center"
      message={renderNotice(message)}
      onRetry={onRetry}
    />
  )
}

// Raster preview served from /raw (Cache-Control: no-cache), so Retry remounts
// the viewer at the same URL. Callers key by path to reset state on replace.
function ImagePreviewPane({
  src,
  path,
  onDims,
}: {
  src: string
  path: string
  onDims: (dims: ImageDimensions | null) => void
}) {
  const [failed, setFailed] = useState(false)
  const [attempt, setAttempt] = useState(0)
  if (failed) {
    return (
      <FailedLoad
        layout="center"
        message="This image could not be loaded. One possibility is that it exceeds the server’s raw-file size cap."
        onRetry={() => {
          setFailed(false)
          onDims(null)
          setAttempt((a) => a + 1)
        }}
      />
    )
  }
  return (
    <ImageZoomViewer
      key={attempt}
      src={src}
      alt={path}
      raster
      onNaturalSize={(size) => onDims({ path, ...size })}
      onError={() => {
        onDims(null)
        setFailed(true)
      }}
    />
  )
}

function SvgPreviewPane({ draft, path }: { draft: string; path: string }) {
  const url = useObjectUrl(draft, "image/svg+xml")
  const declaredSize = useMemo(() => svgIntrinsicSize(draft), [draft])
  // Keyed by path so zoom resets per file but survives edits to this one.
  return (
    <ImageZoomViewer
      key={path}
      src={url ?? ""}
      alt={path}
      raster={false}
      declaredSize={declaredSize}
    />
  )
}

function readOnlyReasonOf(buffer: TabBuffer | undefined): string | undefined {
  const lock = buffer?.readingLock ?? null
  if (lock?.kind === "reopen") {
    return `Reopening as ${lock.label}: the text is replaced when the file has been read again.`
  }
  if (lock?.kind === "reload") {
    return "Reloading from disk: the text is replaced when the file has been read again."
  }
  if (!buffer?.readOnly) return undefined
  return buffer.unwritable !== null && !buffer.pathReadOnly
    ? "This file is read-only: its encoding can't write it back without changing bytes you didn't touch. Reopen or convert it from the encoding menu in the status bar."
    : "This file is read-only: it is a symlink to an external file or a .git path."
}
