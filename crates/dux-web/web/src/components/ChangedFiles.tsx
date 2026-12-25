import {
  memo,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactElement,
} from "react"
import { renderNotice } from "@/components/renderNotice"
import {
  ArrowDownToLine,
  ArrowUpFromLine,
  Check,
  ChevronRight,
  FileCode2,
  GitCommitVertical,
  Minus,
  FolderOpen,
  GitBranch,
  MousePointerClick,
  PanelRightClose,
  Pencil,
  Plus,
  RefreshCw,
  Search,
  Square,
  SquareCheck,
  TriangleAlert,
  Undo2,
  X,
} from "lucide-react"
import { notifyError, notifyInfo, notifyWarning, type Notice as NoticeText } from "@/lib/notify"
import { ReplyError, errorNotice } from "@/lib/jsonRequest"
import {
  changesEmptyHintProse,
  changesEmptyTitleProse,
  chip,
  prose,
  proseText,
  renderProse,
} from "@/lib/prose"
import { EDITOR_TAB_REL } from "@/lib/openerPage"
import { leftOutNotice } from "@/lib/discardOutcome"
import { git } from "@/lib/git"
import { LoadingSentence, Spinner } from "@/components/Spinner"
import { EllipsisMenuTrigger } from "@/components/EllipsisMenuTrigger"
import { ConfirmDiscardFilesDialog } from "@/components/ConfirmDiscardFilesDialog"
import { FileStatusIcon } from "@/components/FileStatusIcon"
import { ExplainedWhenDisabled } from "@/components/ExplainedWhenDisabled"
import { FoldedAway, HEADER_BUTTON_ROW, HeaderButton } from "@/components/HeaderButton"
import { MenuGroupReason, MenuItemReason, MenuReasonsHead } from "@/components/MenuReason"
import { useMenuReason } from "@/hooks/use-menu-reason"
import { SimpleTooltip } from "@/components/SimpleTooltip"
import { StartTruncatedText } from "@/components/StartTruncatedText"
import { matchCharRanges } from "@/lib/searchMatch"
import { RetryButton } from "@/components/ui/retry-button"
import { SearchField } from "@/components/ui/search-field"
import { Checkbox } from "@/components/ui/checkbox"
import { Badge } from "@/components/ui/badge"
import { ActionButton } from "@/components/ui/action-button"
import {
  Card,
  CardAction,
  CardContent,
  CardHeader,
  CardTitle,
} from "@/components/ui/card"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { EmptyState } from "@/components/ui/empty"
import {
  branchShownWithoutCheckout,
  changesGitBlockedReason,
  changesQuietReason,
  directoryGoneReason,
  folderWorkspace,
  isPlainFolderChanges,
  supportsBranchGit,
} from "@/lib/agentWorkspace"
import { Notice } from "@/components/Notice"
import { InlineCode } from "@/components/ui/inline-code"
import { ScrollArea } from "@/components/ui/scroll-area"
import { Separator } from "@/components/ui/separator"
import {
  changedFileCount,
  discardActsOn,
  stageActsOn,
  fileStatusMeta,
  folderCountLabel,
  formatRecapCount,
  isFolderRow,
  isSymlinkRow,
  plainFolderChildrenLabel,
  actingPaths,
  groupDigits,
  type ChangedFileSelection,
  type ChangedFilesRecap,
} from "@/lib/changedFiles"
import {
  forceRefreshChanges,
  openCommit,
  openDiscard,
  openEditor,
  openStandaloneEditorInThisTab,
  pullAgentBranch,
  pushAgentBranch,
  reconcileChanges,
  refreshChanges,
  standaloneEditorHash,
  toggleChangesPane,
  useDuxSelector,
} from "@/lib/store"
import {
  agentChangeBlockReason,
  useAgentChangeBlockSelective,
  useRowDriverLabel,
} from "@/hooks/use-agent-active-elsewhere"
import type { RowBlock } from "@/lib/paneCover"
import type { ChangesSlice, DuxState } from "@/lib/store"
import {
  buildChangesItems,
  changesListStructure,
  changesRowTree,
  layoutChangesItems,
  visibleChangesIndices,
  type ChangesItemHeights,
  type ChangesItemKind,
  type ChangesListItem,
  type ChangesRowPart,
  type ChangesSection,
} from "@/lib/changesWindow"
import { folderKey, isExpandable, type Expansions } from "@/lib/changesTree"
import {
  expansionsFor,
  reconcileFolders,
  retryFolderChildren,
  toggleFolder,
  useExpansions,
} from "@/lib/changesExpansion"
import { FOCUS_RING } from "@/lib/focusRing"
import { useIsMobile } from "@/hooks/use-mobile"
import { REVEAL_ROW } from "@/lib/hoverReveal"
import { cn } from "@/lib/utils"
import type { ChangedFileView, SessionView } from "@/lib/types"
import { agentRoot } from "@/lib/editorRoot"
import { formatRegularCount } from "@/lib/formatRegularCount"
import {
  useChangedFilesController,
  type ChangesBulkVerb,
  type ChangesBusyAction,
} from "@/components/useChangedFilesController"
import { useChangesHeaderFold } from "@/components/useChangesHeaderFold"

const NO_RECAP: ChangedFilesRecap = {
  count: 0,
  additions: 0,
  deletions: 0,
  binaryCount: 0,
  diffExcludedCount: 0,
}

// A section heading is a row at least 44px on a phone and 40px under a finger on
// a computer. Tailwind emits `pointer-coarse:` after `max-md:`, so the combined
// class keeps a phone's at 44px. The tree's file and folder rows are one height
// each way: 40px controls plus the row's padding and border on a phone or under
// a finger, and the padded line with a mouse on a computer.
const TOUCH_MIN_HEIGHT = "max-md:min-h-11 pointer-coarse:min-h-10 max-md:pointer-coarse:min-h-11"

// Fixed 20px column so swapping marker and checkbox never shifts the path;
// on touch the 40px width lives in the checkbox's halo so alignment stays intact.
const STATUS_SLOT = "w-5 h-5 pointer-coarse:h-10"

interface StatusSlotProps {
  status: string
  path: string
  selected: boolean
  onToggleSelected: (path: string) => void
  inTabOrder: boolean
  plainFolder: boolean
}

// Stacks the status icon and selection checkbox in one slot, swapping by
// opacity (not display) so keyboard focus can reach the checkbox without hover.
function StatusSlot({
  status,
  path,
  selected,
  onToggleSelected,
  inTabOrder,
  plainFolder,
}: StatusSlotProps) {
  const label = plainFolder ? "New" : fileStatusMeta(status).label
  // Explicit aria-labelledby avoids base-ui reading hidden input.labels on every
  // commit, which walks the whole document and turns long lists O(n^2).
  const labelId = useId()
  // Matches the trailing ellipsis reveal timing so hover reveals arrive together.
  const reveal = "transition-opacity duration-200 ease-out motion-reduce:transition-none"
  // Keyed on checkbox :focus-visible, not row focus-within, which also fires
  // when the ellipsis menu closes onto its trigger and strands the checkbox shown.
  const keyboard = "group-has-[[data-slot=checkbox]:focus-visible]:"

  return (
    // Tooltip sits on the slot because the marker is pointer-events-none and fades on hover.
    <SimpleTooltip content={label}>
      {/* Stops both root and base-ui's re-dispatched hidden-input clicks from opening the diff. */}
      <div
        role="gridcell"
        className={cn(
          "relative flex shrink-0 items-center justify-center",
          STATUS_SLOT,
        )}
        onClick={(e) => e.stopPropagation()}
      >
        <span
          className={cn(
            "pointer-events-none absolute inset-0 flex items-center justify-center",
            reveal,
            "group-hover:opacity-0",
            `${keyboard}opacity-0`,
            selected && "opacity-0",
          )}
        >
          <FileStatusIcon status={status} label={label} tooltip={false} />
        </span>
        <span id={labelId} className="sr-only">
          Select {path}
        </span>
        <Checkbox
          checked={selected}
          onCheckedChange={() => onToggleSelected(path)}
          aria-labelledby={labelId}
          tabIndex={inTabOrder ? undefined : -1}
          className={cn(
            reveal,
            "opacity-0 group-hover:opacity-100",
            `${keyboard}opacity-100`,
            selected && "opacity-100",
            // Mouse suppresses the halo so near-misses open the diff; touch expands
            // the 14px box to 40x40px, stopping short of the pane divider and path.
            "after:hidden pointer-coarse:after:block pointer-coarse:after:-inset-y-[13px] pointer-coarse:after:-left-[15px] pointer-coarse:after:-right-[11px]",
          )}
        />
      </div>
    </SimpleTooltip>
  )
}

function leafName(path: string): string {
  const trimmed = path.endsWith("/") ? path.slice(0, -1) : path
  const leaf = trimmed.slice(trimmed.lastIndexOf("/") + 1)
  return path.endsWith("/") ? `${leaf}/` : leaf
}

function ExpandToggle({
  expandable,
  expanded,
  contentsId,
  inTabOrder,
  onToggle,
  chevron,
  children,
}: {
  expandable: boolean
  expanded: boolean
  contentsId?: string
  inTabOrder: boolean
  onToggle: () => void
  chevron?: React.ReactNode
  children: React.ReactNode
}) {
  if (!expandable) {
    return (
      <div role="gridcell" className="flex min-w-0 flex-1 items-baseline gap-2">
        {children}
      </div>
    )
  }
  return (
    <div role="gridcell" className="flex min-w-0 flex-1 self-stretch">
      <button
        type="button"
        aria-expanded={expanded}
        aria-controls={expanded ? contentsId : undefined}
        tabIndex={inTabOrder ? undefined : -1}
        onClick={(event) => {
          event.stopPropagation()
          onToggle()
        }}
        className={cn(
          "flex min-w-0 flex-1 items-center gap-2 self-stretch rounded border border-transparent text-left max-md:min-h-10 pointer-coarse:min-h-10",
          FOCUS_RING,
        )}
      >
        {chevron}
        {/* The toggle centres vertically when stretched; the inner span holds the row's line. */}
        <span className="flex min-w-0 flex-1 items-baseline gap-2">{children}</span>
      </button>
    </div>
  )
}

// Clipped single-line wrap: figures that do not fit drop whole onto a hidden
// second line (remaining in the a11y tree) instead of ellipsizing mid-number.
const ROW_LINE = "flex h-5 min-w-0 flex-1 flex-wrap items-center gap-x-2 overflow-hidden"
// Reserves up to 8rem for the filename before trailing figures share the line.
// Its full line height keeps the first flex line 20px, so the line a person sees
// stays centred and a wrapped figure lands wholly on the hidden second line.
const ROW_NAME = "flex h-5 w-[min(8rem,100%)] grow basis-0 items-center"
// Trimmed to the cap band so the name centres by its capitals whatever letters
// it holds; it clips sideways only, so descenders and highlights stay whole.
const ROW_NAME_TEXT =
  "flex-1 font-mono text-sm text-foreground [text-box:trim-both_cap_alphabetic] overflow-x-clip overflow-y-visible"
// Trimmed to the cap band like the name; a browser without the trim keeps the
// font's taller line box, a pixel or two high but whole.
const ROW_FIGURE = "shrink-0 whitespace-nowrap [text-box:trim-both_cap_alphabetic]"

const DIFF_EXCLUDED_HINT =
  "This repository excludes this file from diffs (-diff in .gitattributes), so git reports no line counts for it. Opening it still shows the diff."

interface FileRowProps {
  file: ChangedFileView
  action: "stage" | "unstage"
  sessionId: string
  selected: boolean
  onToggleSelected: (path: string) => void
  onOpenDiff: (path: string) => void
  onEdit: (path: string) => void
  depth: number
  expanded: boolean
  onToggleExpand: (file: ChangedFileView) => void
  contentsId?: string
  refreshError?: NoticeText | null
  onRetryFolder: (file: ChangedFileView) => void
  // Passed as primitives rather than GridRowProps so memoized FileRow skips unchanged renders.
  rowIndex: number
  active: boolean
  // Highlighted only at depth 0: expanded children appear because their folder matched.
  needle: string
  writeBlocked: string | null
  plainFolder: boolean
  openedCountLabel: string | null
  openedAdditions: number
}

// Roving tab stop for treegrid rows; inactive rows keep their controls out of Tab order.
interface GridRowProps {
  rowIndex: number
  active: boolean
}

function gridRowAttrs({ rowIndex, active }: GridRowProps) {
  return { "aria-rowindex": rowIndex, tabIndex: active ? 0 : -1 }
}
const ROW_FOCUS = cn("border border-transparent", FOCUS_RING)

const DEPTH_INDENT_REM = 1
function depthIndent(depth: number): React.CSSProperties | undefined {
  return depth > 0
    ? { paddingLeft: `calc(var(--row-pad) + ${depth * DEPTH_INDENT_REM}rem)` }
    : undefined
}

// Mobile has no in-page editor overlay; navigating in-tab lets Back return to Changes.
function openChangedFile(
  sessionId: string,
  path: string,
  mode: "diff" | "file",
  isMobile: boolean,
): void {
  const root = agentRoot(sessionId)
  if (isMobile) openStandaloneEditorInThisTab(root, { mode, path })
  else if (mode === "diff") openEditor(root, path, "diff")
  else openEditor(root, path)
}

const FileRow = memo(function FileRow({
  file,
  action,
  sessionId,
  selected,
  onToggleSelected,
  onOpenDiff,
  onEdit,
  depth,
  expanded,
  onToggleExpand,
  contentsId,
  refreshError = null,
  onRetryFolder,
  rowIndex,
  active,
  needle,
  writeBlocked,
  plainFolder,
  openedCountLabel,
  openedAdditions,
}: FileRowProps) {
  const grid: GridRowProps = { rowIndex, active }
  const inTabOrder = active
  const { kind } = fileStatusMeta(file.status)
  const [busy, setBusy] = useState(false)
  // Lazy-mounted to skip popup trees on unopened rows; kept mounted once opened
  // so the close animation can finish.
  const [menuMounted, setMenuMounted] = useState(false)

  async function runAction() {
    setBusy(true)
    try {
      if (action === "stage") {
        const report = await git.stage(sessionId, file.path)
        const notice = leftOutNotice(report)
        if (notice) notifyInfo(notice)
      } else {
        await git.unstage(sessionId, file.path)
      }
      // Server refresh over the socket moves the row and confirms the action.
    } catch (err) {
      const fallback = action === "stage" ? "Could not stage the file." : "Could not unstage the file."
      const notice = errorNotice(err, fallback)
      if (err instanceof ReplyError) {
        if (err.reason === "changed" && err.subject === "file") {
          void reconcileChanges(sessionId)
          notifyInfo(notice)
        } else if (
          err.reason === "in-the-way" ||
          err.kind === "try-again" ||
          (err.reason === "unknown" && err.subject === "session")
        ) {
          notifyWarning(notice)
        } else {
          notifyError(notice)
        }
      } else {
        notifyError(notice)
      }
    } finally {
      setBusy(false)
    }
  }

  function runDiscard() {
    openDiscard({
      sessionId,
      path: file.path,
      untracked: kind === "untracked",
      row: file,
    })
  }

  const isFolder = isFolderRow(file)
  const isSymlink = isSymlinkRow(file)
  const folderCount = folderCountLabel(file) ?? openedCountLabel
  const additions =
    plainFolder && file.kind === "directory" && file.file_count === undefined
      ? openedAdditions
      : file.additions
  const expandable = isExpandable(file)
  const showEdit = kind !== "deleted" && !isFolder && !isSymlink && !file.non_utf8_name
  const showStageAction = !plainFolder && (action === "unstage" || stageActsOn(file))
  const showDiscard = action === "stage" && discardActsOn(file)
  const hasMenuItems = showEdit || showStageAction || showDiscard
  const writeReason = useMenuReason(
    showStageAction || showDiscard ? writeBlocked : null,
  )
  const displayPath = isFolder ? `${file.path}/` : file.path
  const openRow = () => {
    if (isSymlink) {
      notifyInfo(
        prose`${chip(file.path)} is a symbolic link; dux does not follow links in this list.`,
      )
      return
    }
    onOpenDiff(file.path)
  }

  return (
    <div
      role="row"
      // Headings are level 1, so a section's rows start at 2.
      aria-level={depth + 2}
      aria-expanded={expandable ? expanded : undefined}
      {...gridRowAttrs(grid)}
      className={cn(
        // Touch pads 8px further in (matching headings) to clear the pane divider grab zone.
        "group flex items-center gap-2 rounded pr-1 pl-(--row-pad) py-1 hover:bg-muted max-md:min-h-11 [--row-pad:--spacing(1)] pointer-coarse:[--row-pad:--spacing(3)]",
        ROW_FOCUS,
        REVEAL_ROW,
        !isFolder && "cursor-pointer",
      )}
      style={depthIndent(depth)}
      onClick={!isFolder ? openRow : undefined}
    >
      <StatusSlot
        status={file.status}
        path={file.path}
        selected={selected}
        onToggleSelected={onToggleSelected}
        inTabOrder={inTabOrder}
        plainFolder={plainFolder}
      />

      <ExpandToggle
        expandable={expandable}
        expanded={expanded}
        contentsId={contentsId}
        inTabOrder={inTabOrder}
        onToggle={() => onToggleExpand(file)}
        chevron={
          <ChevronRight
            aria-hidden
            className={cn(
              "size-3.5 shrink-0 text-muted-foreground transition-transform motion-reduce:transition-none",
              expanded && "rotate-90",
            )}
          />
        }
      >
        <span className={ROW_LINE}>
          <span className={ROW_NAME}>
            <StartTruncatedText
              text={depth > 0 ? leafName(displayPath) : displayPath}
              className={ROW_NAME_TEXT}
              matches={depth > 0 ? undefined : matchCharRanges(file.path, [needle])}
            />
          </span>

          {folderCount !== null && (
            <span className={cn("font-mono text-xs text-muted-foreground", ROW_FIGURE)}>
              {folderCount}
            </span>
          )}

          {file.diff_excluded && (
            <SimpleTooltip content={DIFF_EXCLUDED_HINT}>
              <span className={cn("font-mono text-xs text-dux-diff-excluded", ROW_FIGURE)}>
                Excl
              </span>
            </SimpleTooltip>
          )}

          {!file.binary && !file.diff_excluded && (additions > 0 || file.deletions > 0) && (
            <span className={cn("font-mono text-xs", ROW_FIGURE)}>
              {additions > 0 && (
                <span className="text-dux-added">+{additions}</span>
              )}
              {additions > 0 && file.deletions > 0 && " "}
              {file.deletions > 0 && (
                <span className="text-dux-deleted">−{file.deletions}</span>
              )}
            </span>
          )}
        </span>
      </ExpandToggle>

      {/* Cell pads 8px each side (16px with row gap) to keep clear of adjacent
        * click targets: the folder toggle on the left and the ⋯ trigger on the right. */}
      {refreshError !== null && (
        <div role="gridcell" className="shrink-0 px-2">
          <SimpleTooltip content={renderNotice(refreshError)}>
            <RetryButton
              size="cell"
              warning
              label="Couldn't refresh · Retry"
              tabIndex={inTabOrder ? undefined : -1}
              onRetry={(event) => {
                event.stopPropagation()
                onRetryFolder(file)
              }}
            />
          </SimpleTooltip>
        </div>
      )}

      {hasMenuItems && (
      /* Stops clicks on the trigger and portaled menu items from bubbling to the row's open-diff handler. */
      <div
        role="gridcell"
        className="flex shrink-0 items-center"
        onClick={(e) => e.stopPropagation()}
      >
        <DropdownMenu
          onOpenChange={(open) => {
            if (open) setMenuMounted(true)
          }}
        >
          <EllipsisMenuTrigger
            placement="row"
            reveal="hover"
            busy={busy}
            tabIndex={inTabOrder ? undefined : -1}
            aria-label={`Actions for ${file.path}`}
          />
          {menuMounted ? (
            <DropdownMenuContent side="bottom" align="end">
              {/* Stays enabled when writes are blocked: the editor opens read-only. */}
              {showEdit && (
                <DropdownMenuItem onClick={() => onEdit(file.path)}>
                  <Pencil />
                  Edit
                </DropdownMenuItem>
              )}
              {showStageAction && (
                <>
                  <MenuGroupReason reasons={[writeReason]} apart={showEdit} />
                  <DropdownMenuItem
                    disabled={writeBlocked !== null}
                    aria-describedby={writeReason.describedBy}
                    onClick={() => void runAction()}
                  >
                    {action === "stage" ? <Plus /> : <Minus />}
                    {action === "stage" ? "Stage" : "Unstage"}
                  </DropdownMenuItem>
                </>
              )}
              {showDiscard && (
                <>
                  {showStageAction ? (
                    <DropdownMenuSeparator />
                  ) : plainFolder && writeBlocked === null && showEdit ? (
                    <DropdownMenuSeparator />
                  ) : (
                    <MenuGroupReason reasons={[writeReason]} apart={showEdit} />
                  )}
                  <DropdownMenuItem
                    disabled={writeBlocked !== null}
                    aria-describedby={writeReason.describedBy}
                    onClick={runDiscard}
                  >
                    <Undo2 />
                    Discard…
                  </DropdownMenuItem>
                </>
              )}
            </DropdownMenuContent>
          ) : null}
        </DropdownMenu>
      </div>
      )}
    </div>
  )
})

interface GroupHeaderProps {
  heading: string
  shown: number
  total: number
  recap: ChangedFilesRecap
  filtering: boolean
  open: boolean
  controls: string
  onToggleOpen: () => void
  inTabOrder: boolean
}

// Spoken form keeps exact un-abbreviated counts where the visual recap abbreviates.
function recapLabel(scope: string, recap: ChangedFilesRecap): string {
  const lines = (n: number, verb: string) =>
    `${formatRegularCount(n, "line")} ${verb}`
  const parts: string[] = []
  if (recap.additions > 0) parts.push(lines(recap.additions, "added"))
  if (recap.deletions > 0) parts.push(lines(recap.deletions, "removed"))
  if (recap.binaryCount > 0) {
    parts.push(formatRegularCount(recap.binaryCount, "binary file"))
  }
  if (recap.diffExcludedCount > 0) {
    parts.push(formatRegularCount(recap.diffExcludedCount, "excluded file"))
  }
  return `${scope}: ${parts.join(", ")}`
}

function ChangesRecap({
  scope,
  recap,
  ref,
  className,
}: {
  scope: string
  recap: ChangedFilesRecap
  ref?: React.Ref<HTMLSpanElement>
  className?: string
}) {
  const { additions, deletions, binaryCount, diffExcludedCount } = recap
  const hasLines = additions > 0 || deletions > 0
  if (!hasLines && binaryCount === 0 && diffExcludedCount === 0) return null

  // Clipped single-line wrap drops overflowing figures whole; the zero-width
  // h-4 strut forces even a single overly wide figure onto the hidden second line.
  return (
    <span
      ref={ref}
      className={cn(
        "flex h-4 min-w-0 shrink flex-wrap items-center overflow-hidden font-mono text-xs",
        className,
      )}
      aria-label={recapLabel(scope, recap)}
    >
      <span aria-hidden className="h-4 w-0 shrink-0 self-start" />
      {additions > 0 && (
        <span className={cn("text-dux-added", RECAP_FIGURE)}>+{formatRecapCount(additions)}</span>
      )}
      {deletions > 0 && (
        <span className={cn("text-dux-deleted", RECAP_FIGURE)}>
          {additions > 0 ? " " : ""}−{formatRecapCount(deletions)}
        </span>
      )}
      {binaryCount > 0 && (
        <span className={cn("text-muted-foreground", RECAP_FIGURE)}>
          {hasLines ? " · " : ""}
          {groupDigits(binaryCount)} bin
        </span>
      )}
      {diffExcludedCount > 0 && (
        <span className={cn("text-dux-diff-excluded", RECAP_FIGURE)}>
          {hasLines || binaryCount > 0 ? " · " : ""}
          {groupDigits(diffExcludedCount)} excl
        </span>
      )}
    </span>
  )
}

// `whitespace-pre` keeps leading separators inside each figure; `text-box` trim
// aligns mono digits visually with the heading and badge.
const RECAP_FIGURE = "shrink-0 whitespace-pre [text-box:trim-both_cap_alphabetic]"

function GroupHeader({
  heading,
  shown,
  total,
  recap,
  filtering,
  open,
  controls,
  onToggleOpen,
  inTabOrder,
}: GroupHeaderProps) {
  return (
    <button
      type="button"
      aria-expanded={open}
      aria-controls={controls}
      tabIndex={inTabOrder ? undefined : -1}
      onClick={onToggleOpen}
      className={cn(
        "flex w-full items-center gap-2 rounded px-1 py-1 text-sm font-medium outline-none hover:bg-muted focus-visible:ring-3 focus-visible:ring-ring/50 pointer-coarse:pl-3",
        TOUCH_MIN_HEIGHT,
      )}
    >
      {/* Recap shrinks first (`shrink-[1000]` rather than lowering heading shrink
          below 1, since flex-shrink sums under 1 leave overflow unabsorbed). */}
      <span className="min-w-0 grow truncate text-left">{heading}</span>
      <ChangesRecap scope={heading} recap={recap} className="shrink-[1000]" />
      <Badge variant="secondary">
        {filtering ? `${groupDigits(shown)} of ${groupDigits(total)}` : groupDigits(shown)}
      </Badge>
    </button>
  )
}

// Opens the in-page editor on desktop, or links to the standalone editor on
// mobile (where the overlay does not render) to preserve native link gestures.
function OpenEditorButton({
  sessionId,
  isMobile,
  unavailable,
  folded,
  buttonRef,
}: {
  sessionId: string
  isMobile: boolean
  unavailable: string | null
  folded: boolean
  buttonRef: (node: HTMLElement | null) => void
}) {
  const root = agentRoot(sessionId)
  const shared = {
    ref: buttonRef,
    icon: <FileCode2 />,
    label: "Editor",
    words: "computer",
  } as const
  if (unavailable !== null) {
    // Render a disabled button on mobile too: anchors have no native disabled state.
    return (
      <FoldedAway folded={folded}>
        <ExplainedWhenDisabled disabled hint={unavailable} className="rounded-lg">
          <HeaderButton {...shared} disabled />
        </ExplainedWhenDisabled>
      </FoldedAway>
    )
  }
  return (
    <FoldedAway folded={folded}>
      <SimpleTooltip content="Open editor">
        {isMobile ? (
          <HeaderButton
            {...shared}
            nativeButton={false}
            render={
              <a
                href={standaloneEditorHash(root)}
                target="_blank"
                rel={EDITOR_TAB_REL}
              />
            }
          />
        ) : (
          <HeaderButton {...shared} onClick={() => openEditor(root)} />
        )}
      </SimpleTooltip>
    </FoldedAway>
  )
}

interface ChangesHeaderProps {
  sessionId: string
  stagedCount: number
  recap: ChangedFilesRecap
  branchGit: boolean
  plainFolder: boolean
  isMobile: boolean
  gitBlocked: string | null
  editorBlocked: string | null
  changeBlock: RowBlock | null
}

function ChangesHeader({
  sessionId,
  stagedCount,
  recap,
  branchGit,
  plainFolder,
  isMobile,
  gitBlocked,
  editorBlocked,
  changeBlock,
}: ChangesHeaderProps) {
  const { folded, headerRef, titleRef, recapRef, editorRef, triggerRef } =
    useChangesHeaderFold()
  const driver = useRowDriverLabel({ sessionId })
  const writeBlocked =
    gitBlocked ?? (changeBlock === null ? null : agentChangeBlockReason(changeBlock, driver))
  const blocked = writeBlocked !== null
  const editorReason = folded ? editorBlocked : null
  const gitReasonShared = !plainFolder && editorReason !== null && writeBlocked === editorReason
  const editorLine = useMenuReason(editorReason)
  const gitLine = useMenuReason(!plainFolder && blocked && !gitReasonShared ? writeBlocked : null)
  const commitLine = useMenuReason(
    !plainFolder && !blocked && stagedCount === 0 ? NOTHING_STAGED : null,
  )
  const describedBy = blocked
    ? gitReasonShared
      ? editorLine.describedBy
      : gitLine.describedBy
    : undefined
  const root = agentRoot(sessionId)

  return (
    <CardHeader
      ref={headerRef}
      data-toast-clear
      className="flex items-center justify-between gap-2 border-b"
    >
      <div className="flex min-w-0 items-center gap-2">
        <CardTitle ref={titleRef} className="max-w-full shrink-0 truncate">
          Changes
        </CardTitle>
        <ChangesRecap ref={recapRef} scope="Changes" recap={recap} />
      </div>
      <CardAction className={cn(HEADER_BUTTON_ROW, "relative self-center")}>
        <OpenEditorButton
          sessionId={sessionId}
          isMobile={isMobile}
          unavailable={editorBlocked}
          folded={folded}
          buttonRef={editorRef}
        />
        <DropdownMenu>
          <EllipsisMenuTrigger
            ref={triggerRef}
            placement="header"
            aria-label="Changes actions"
          />
          <DropdownMenuContent align="end">
            {gitReasonShared ? <MenuReasonsHead reasons={[editorLine]} /> : null}
            {folded ? (
              <>
                {gitReasonShared ? null : <MenuGroupReason reasons={[editorLine]} />}
                <DropdownMenuItem
                  disabled={editorReason !== null}
                  aria-describedby={editorLine.describedBy}
                  {...(isMobile && editorReason === null
                    ? {
                        render: (
                          <a
                            href={standaloneEditorHash(root)}
                            target="_blank"
                            rel={EDITOR_TAB_REL}
                          />
                        ),
                      }
                    : { onClick: () => openEditor(root) })}
                >
                  <FileCode2 />
                  Open editor
                </DropdownMenuItem>
                <DropdownMenuSeparator />
              </>
            ) : null}
            {/* Quiet panes disable Refresh too: server polls and panel reopen re-probe automatically. */}
            {folded ? (
              <MenuGroupReason reasons={[gitLine]} />
            ) : (
              <MenuReasonsHead reasons={[gitLine]} />
            )}
            {!plainFolder ? (
              <>
                <DropdownMenuItem
                  onClick={() => openCommit(sessionId)}
                  disabled={blocked || stagedCount === 0}
                  aria-describedby={describedBy ?? commitLine.describedBy}
                >
                  <GitCommitVertical />
                  Commit…
                </DropdownMenuItem>
                <MenuItemReason reason={commitLine} />
              </>
            ) : null}
            {branchGit ? (
              <>
                <DropdownMenuItem
                  onClick={() => void pushAgentBranch(sessionId)}
                  disabled={blocked}
                  aria-describedby={describedBy}
                >
                  <ArrowUpFromLine />
                  Push
                </DropdownMenuItem>
                <DropdownMenuItem
                  onClick={() => void pullAgentBranch(sessionId)}
                  disabled={blocked}
                  aria-describedby={describedBy}
                >
                  <ArrowDownToLine />
                  Pull
                </DropdownMenuItem>
              </>
            ) : null}
            <DropdownMenuItem
              disabled={gitBlocked !== null}
              aria-describedby={gitBlocked !== null ? describedBy : undefined}
              onClick={() => {
                void forceRefreshChanges().catch((error) =>
                  notifyError(errorNotice(error, "Could not refresh the changes.")),
                )
              }}
            >
              <RefreshCw />
              {plainFolder ? "Refresh files" : "Refresh changes"}
            </DropdownMenuItem>
            {!isMobile ? (
              <>
                <DropdownMenuSeparator />
                <DropdownMenuItem onClick={() => toggleChangesPane()}>
                  <PanelRightClose />
                  Hide Changes pane
                </DropdownMenuItem>
              </>
            ) : null}
          </DropdownMenuContent>
        </DropdownMenu>
      </CardAction>
    </CardHeader>
  )
}

interface BulkToolbarProps {
  selected: ChangedFileSelection
  // File counts (expanding checked folders); discard excludes non-discardable rows.
  counts: { staged: number; unstaged: number; discard: number }
  busy: ChangesBusyAction
  visibleCount: number
  allVisibleChecked: boolean
  onRunBulk: (verb: ChangesBulkVerb) => void
  onDiscard: () => void
  onToggleVisible: () => void
  onClear: () => void
  writeBlocked: string | null
  plainFolder: boolean
}

const NOTHING_STAGED = "Nothing is staged yet. Stage a file to commit it."

const NOTHING_TO_STAGE =
  "Nothing selected can be staged: a worktree of this repository, and a folder holding only repositories, are left out of a stage."
const NOTHING_TO_DISCARD =
  "Nothing selected can be discarded: a worktree of this repository, and a folder holding only repositories, have nothing a delete would remove."

function BulkToolbar({
  selected,
  counts,
  busy,
  visibleCount,
  allVisibleChecked,
  onRunBulk,
  onDiscard,
  onToggleVisible,
  onClear,
  writeBlocked,
  plainFolder,
}: BulkToolbarProps) {
  const blocked = writeBlocked !== null
  const stageNothing = !blocked && counts.unstaged === 0
  const discardNothing = !blocked && counts.discard === 0
  const showDiscard = selected.unstaged.size > 0
  const showStage = !plainFolder && selected.unstaged.size > 0
  const writeReason = useMenuReason(writeBlocked)
  const stageReason = useMenuReason(showStage && stageNothing ? NOTHING_TO_STAGE : null)
  const discardReason = useMenuReason(
    !plainFolder && showDiscard && discardNothing ? NOTHING_TO_DISCARD : null,
  )
  const showUnstage = !plainFolder && selected.staged.size > 0
  const ticked = selected.staged.size + selected.unstaged.size
  return (
    <div
      role="toolbar"
      aria-label="Actions for the selected files"
      className="flex items-center justify-between gap-2 border-b p-2"
    >
      <DropdownMenu>
        <DropdownMenuTrigger
          render={
            <ActionButton
              purpose="standard"
              size="lg"
              width="shrink"
              opensMenu={busy !== null ? "working" : true}
            >
              {`${groupDigits(ticked)} selected`}
            </ActionButton>
          }
        />
        <DropdownMenuContent align="start">
          <MenuReasonsHead reasons={[writeReason]} />
          {showStage ? (
            <>
              <DropdownMenuItem
                disabled={blocked || busy !== null || counts.unstaged === 0}
                aria-busy={busy === "stage"}
                aria-describedby={writeReason.describedBy ?? stageReason.describedBy}
                onClick={() => onRunBulk("stage")}
              >
                {busy === "stage" ? <Spinner size="md" /> : <Plus />}
                Stage {groupDigits(counts.unstaged)}
              </DropdownMenuItem>
              <MenuItemReason reason={stageReason} />
            </>
          ) : null}
          {showUnstage ? (
            <DropdownMenuItem
              disabled={blocked || busy !== null}
              aria-busy={busy === "unstage"}
              aria-describedby={writeReason.describedBy}
              onClick={() => onRunBulk("unstage")}
            >
              {busy === "unstage" ? <Spinner size="md" /> : <Minus />}
              Unstage {groupDigits(counts.staged)}
            </DropdownMenuItem>
          ) : null}
          {showDiscard ? (
            <>
              {showStage || showUnstage ? <DropdownMenuSeparator /> : null}
              <DropdownMenuItem
                disabled={blocked || busy !== null || counts.discard === 0}
                aria-busy={busy === "discard"}
                aria-describedby={writeReason.describedBy ?? discardReason.describedBy}
                onClick={onDiscard}
              >
                {busy === "discard" ? <Spinner size="md" /> : <Undo2 />}
                Discard {groupDigits(counts.discard)}…
              </DropdownMenuItem>
              <MenuItemReason reason={discardReason} />
            </>
          ) : null}
          {/* Deliberately enabled while busy: toggles visible checkboxes like row clicks do. */}
          {visibleCount > 0 ? (
            <>
              <DropdownMenuSeparator />
              <DropdownMenuItem onClick={onToggleVisible}>
                {allVisibleChecked ? <Square /> : <SquareCheck />}
                {allVisibleChecked ? "Select none" : "Select all"}
              </DropdownMenuItem>
            </>
          ) : null}
        </DropdownMenuContent>
      </DropdownMenu>
      <SimpleTooltip content="Clear selection">
        <ActionButton purpose="standard" size="lg" icon={X} iconOnly onClick={onClear}>
          Clear selection
        </ActionButton>
      </SimpleTooltip>
    </div>
  )
}

const OVERSCAN = 10
// Matches the list container's `p-3` padding between scroll top and the first item.
const LIST_PADDING = 12
const ITEM_KINDS: ChangesItemKind[] = [
  "header",
  "row",
  "loading",
  "failed",
  "empty",
  "separator",
]
// Padding on each positioned holder so measured offsetHeight includes item spacing.
const ITEM_SPACING: Record<ChangesItemKind, string> = {
  header: "pb-1",
  row: "pb-0.5",
  loading: "pb-0.5",
  failed: "pb-0.5",
  empty: "pb-0.5",
  separator: "py-1",
}
// Initial desktop pixel heights (spacing included) until each kind is measured.
const DEFAULT_ITEM_HEIGHTS: ChangesItemHeights = {
  header: 32,
  row: 42,
  loading: 30,
  failed: 42,
  empty: 30,
  separator: 9,
}

function EmptyRow({
  depth,
  grid,
  plainFolder,
}: {
  depth: number
  grid: GridRowProps
  plainFolder: boolean
}) {
  return (
    <div
      role="row"
      aria-level={depth + 2}
      {...gridRowAttrs(grid)}
      className={cn(
        "flex items-center gap-2 rounded px-1 py-1 text-sm text-muted-foreground",
        ROW_FOCUS,
      )}
      style={depthIndent(depth)}
    >
      <div role="gridcell">
        {plainFolder ? "This folder is empty." : "Nothing git lists here anymore."}
      </div>
    </div>
  )
}

function LoadingRow({ depth, grid }: { depth: number; grid: GridRowProps }) {
  return (
    <div
      role="row"
      aria-level={depth + 2}
      {...gridRowAttrs(grid)}
      className={cn(
        "flex items-center gap-2 rounded px-1 py-1 text-sm text-muted-foreground",
        ROW_FOCUS,
      )}
      style={depthIndent(depth)}
    >
      <div role="gridcell" className="flex items-center gap-2">
        <LoadingSentence size="sm" announce>
          Loading…
        </LoadingSentence>
      </div>
    </div>
  )
}

function FailedRow({
  depth,
  message,
  onRetry,
  grid,
}: {
  depth: number
  message: NoticeText
  onRetry: () => void
  grid: GridRowProps
}) {
  return (
    <div
      role="row"
      aria-level={depth + 2}
      {...gridRowAttrs(grid)}
      className={cn(
        "flex items-center gap-2 rounded px-1 py-1 text-sm max-md:min-h-11",
        ROW_FOCUS,
      )}
      style={depthIndent(depth)}
    >
      <div role="gridcell" className="flex min-w-0 flex-1 items-center gap-2">
        <TriangleAlert aria-hidden className="size-4 shrink-0 text-destructive" />
        <span className="min-w-0 flex-1 text-muted-foreground">
          {renderNotice(message)}
        </span>
      </div>
      <div role="gridcell" className="shrink-0">
        <RetryButton
          size="row"
          tabIndex={grid.active ? undefined : -1}
          onRetry={onRetry}
        />
      </div>
    </div>
  )
}

interface ChangesListProps {
  expansions: Expansions
  changed: { staged: ChangedFileView[]; unstaged: ChangedFileView[] }
  filtered: { staged: ChangedFileView[]; unstaged: ChangedFileView[] }
  recap: { staged: ChangedFilesRecap; unstaged: ChangedFilesRecap }
  selected: ChangedFileSelection
  sessionId: string
  query: string
  filtering: boolean
  branchGit: boolean
  plainFolder: boolean
  onToggle: (section: "staged" | "unstaged", path: string) => void
  onToggleFolder: (section: "staged" | "unstaged", file: ChangedFileView) => void
  writeBlocked: string | null
}

function summarizePlainFolder(
  section: ChangesSection,
  rows: readonly ChangedFileView[],
  expansions: Expansions,
): ChangedFilesRecap {
  const summary: ChangedFilesRecap = {
    count: 0,
    additions: 0,
    deletions: 0,
    binaryCount: 0,
    diffExcludedCount: 0,
  }
  const visit = (list: readonly ChangedFileView[]) => {
    for (const file of list) {
      if (file.kind === "directory" && file.file_count === undefined) {
        const node = expansions.get(folderKey(section, file.path))
        if (node?.children !== null && node?.children !== undefined) {
          visit(node.children)
        }
        continue
      }
      summary.count += changedFileCount(file)
      if (file.binary) {
        summary.binaryCount += 1
        continue
      }
      if (file.diff_excluded) {
        summary.diffExcludedCount += 1
        continue
      }
      summary.additions += file.additions
      summary.deletions += file.deletions
    }
  }
  visit(rows)
  return summary
}

function ChangesList({
  expansions,
  changed,
  filtered,
  recap,
  selected,
  sessionId,
  query,
  filtering,
  branchGit,
  plainFolder,
  onToggle,
  onToggleFolder,
  writeBlocked,
}: ChangesListProps) {
  const hasChanges = changed.staged.length > 0 || changed.unstaged.length > 0
  const hasMatches = filtered.staged.length > 0 || filtered.unstaged.length > 0
  const isMobile = useIsMobile()
  const openDiff = useCallback(
    (path: string) => openChangedFile(sessionId, path, "diff", isMobile),
    [sessionId, isMobile],
  )
  const openFile = useCallback(
    (path: string) => openChangedFile(sessionId, path, "file", isMobile),
    [sessionId, isMobile],
  )
  const toggleStaged = useCallback(
    (path: string) => onToggle("staged", path),
    [onToggle],
  )
  const toggleUnstaged = useCallback(
    (path: string) => onToggle("unstaged", path),
    [onToggle],
  )
  const retryStaged = useCallback(
    (file: ChangedFileView) => retryFolderChildren(sessionId, "staged", file.path),
    [sessionId],
  )
  const retryUnstaged = useCallback(
    (file: ChangedFileView) => retryFolderChildren(sessionId, "unstaged", file.path),
    [sessionId],
  )
  const expandStaged = useCallback(
    (file: ChangedFileView) => onToggleFolder("staged", file),
    [onToggleFolder],
  )
  const expandUnstaged = useCallback(
    (file: ChangedFileView) => onToggleFolder("unstaged", file),
    [onToggleFolder],
  )
  const [open, setOpen] = useState<Record<ChangesSection, boolean>>({
    staged: true,
    unstaged: true,
  })
  const toggleOpen = (section: ChangesSection) =>
    setOpen((previous) => ({ ...previous, [section]: !previous[section] }))

  const items = useMemo(
    () =>
      buildChangesItems({
        staged: { files: filtered.staged, open: open.staged },
        unstaged: { files: filtered.unstaged, open: open.unstaged },
        expansions,
      }),
    [filtered, open, expansions],
  )

  // Item heights are measured from the DOM because CSS breakpoints and coarse pointers resize rows.
  const [heights, setHeights] = useState<ChangesItemHeights>(DEFAULT_ITEM_HEIGHTS)
  const offsets = useMemo(() => layoutChangesItems(items, heights), [items, heights])
  const [viewportEl, setViewportEl] = useState<HTMLDivElement | null>(null)
  // Ref mirrors the viewport element for imperative keyboard scroll updates.
  const viewportRef = useRef<HTMLDivElement | null>(null)
  const attachViewport = useCallback((element: HTMLDivElement | null) => {
    viewportRef.current = element
    setViewportEl(element)
  }, [])
  const [scrollTop, setScrollTop] = useState(0)
  const [viewportHeight, setViewportHeight] = useState(400)
  const [viewportWidth, setViewportWidth] = useState(0)
  const listRef = useRef<HTMLDivElement | null>(null)

  useEffect(() => {
    if (!viewportEl) return
    // observe() fires immediately, seeding initial dimensions and tracking resizes.
    const observer = new ResizeObserver(() => {
      setViewportHeight(viewportEl.clientHeight)
      setViewportWidth(viewportEl.clientWidth)
    })
    observer.observe(viewportEl)
    return () => observer.disconnect()
  }, [viewportEl])

  // Re-measure on width changes because crossing the mobile breakpoint resizes rows.
  useLayoutEffect(() => {
    const list = listRef.current
    if (!list) return
    let next: ChangesItemHeights | null = null
    for (const kind of ITEM_KINDS) {
      const el = list.querySelector<HTMLElement>(`[data-item-kind="${kind}"]`)
      const measured = el?.offsetHeight ?? 0
      if (measured > 0 && measured !== (next ?? heights)[kind]) {
        next = { ...(next ?? heights), [kind]: measured }
      }
    }
    if (next) setHeights(next)
  }, [items, heights, viewportWidth])

  // Keep the focused item mounted while scrolled out of view so focus is not lost to the page.
  const [focusedKey, setFocusedKey] = useState<string | null>(null)
  const pinned = useMemo(() => {
    if (focusedKey === null) return null
    const index = items.findIndex((item) => item.key === focusedKey)
    return index >= 0 ? index : null
  }, [items, focusedKey])
  const indices = visibleChangesIndices(
    offsets,
    scrollTop - LIST_PADDING,
    viewportHeight,
    OVERSCAN,
    pinned,
  )

  const rowItems = useMemo(
    () => items.flatMap((item, index) => (item.kind === "separator" ? [] : [index])),
    [items],
  )
  const rowNumber = useMemo(() => {
    const numbers = new Map<number, number>()
    rowItems.forEach((index, position) => numbers.set(index, position + 1))
    return numbers
  }, [rowItems])
  const [activeKey, setActiveKey] = useState<string | null>(null)
  const activeIndex = useMemo(() => {
    const found = activeKey === null ? -1 : items.findIndex((item) => item.key === activeKey)
    return found >= 0 && items[found]!.kind !== "separator" ? found : (rowItems[0] ?? -1)
  }, [items, activeKey, rowItems])
  const gridFor = (index: number): GridRowProps => ({
    rowIndex: rowNumber.get(index) ?? 0,
    active: index === activeIndex,
  })
  // Deferred because a keyboard target outside the window mounts on the next render.
  const [pendingFocus, setPendingFocus] = useState<string | null>(null)
  const focusItem = (index: number) => {
    const item = items[index]
    if (!item) return
    setActiveKey(item.key)
    setFocusedKey(item.key)
    const top = offsets[index]! + LIST_PADDING
    const bottom = offsets[index + 1]! + LIST_PADDING
    let nextTop: number | null = null
    if (top < scrollTop) nextTop = top
    else if (bottom > scrollTop + viewportHeight) nextTop = Math.max(0, bottom - viewportHeight)
    if (nextTop !== null) {
      if (viewportRef.current) viewportRef.current.scrollTop = nextTop
      setScrollTop(nextTop)
    }
    setPendingFocus(item.key)
  }
  useLayoutEffect(() => {
    if (pendingFocus === null) return
    const holder = [...(listRef.current?.querySelectorAll<HTMLElement>("[data-item-key]") ?? [])].find(
      (element) => element.dataset.itemKey === pendingFocus,
    )
    const row = holder?.querySelector<HTMLElement>('[role="row"]')
    if (!row) return
    row.focus()
    setPendingFocus(null)
  }, [pendingFocus, focusedKey, scrollTop, items])

  // Restore focus to a surviving ancestor or neighbour when the focused row unmounts.
  const lastFocus = useRef<{ key: string; index: number } | null>(null)
  useLayoutEffect(() => {
    const last = lastFocus.current
    if (!last) return
    const still = items.findIndex((item) => item.key === last.key)
    if (still >= 0) {
      last.index = still
      return
    }
    const active = document.activeElement
    if (active && active !== document.body && !listRef.current?.contains(active)) {
      lastFocus.current = null
      return
    }
    lastFocus.current = null
    const cut = last.key.indexOf(":")
    const section = last.key.slice(0, cut)
    const path = last.key.slice(cut + 1).split("\u0000")[0]!
    let target = -1
    for (let end = path.lastIndexOf("/"); end > 0 && target < 0; end = path.lastIndexOf("/", end - 1)) {
      target = items.findIndex((item) => item.key === `${section}:${path.slice(0, end)}`)
    }
    if (target < 0 && rowItems.length > 0) {
      target = rowItems.find((index) => index >= last.index) ?? rowItems[rowItems.length - 1]!
    }
    if (target >= 0) focusItem(target)
    // Only a change of the items can take a row away.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [items])

  const onGridKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    const target = event.target as HTMLElement
    if (target.getAttribute("role") !== "row") return
    const key = (target.closest("[data-item-key]") as HTMLElement | null)?.dataset.itemKey
    const index = items.findIndex((item) => item.key === key)
    if (index < 0) return
    const item = items[index]!
    const position = rowItems.indexOf(index)
    const depthOf = (at: number) => {
      const other = items[at]!
      return other.kind === "header" || other.kind === "separator" ? -1 : other.depth
    }
    const parentOf = (at: number) => {
      const depth = depthOf(at)
      for (let above = at - 1; above >= 0; above -= 1) {
        const other = items[above]!
        if (other.kind === "header") return above
        if (other.kind === "row" && other.depth < depth) return above
      }
      return -1
    }
    let handled = true
    switch (event.key) {
      case "ArrowDown":
        if (position + 1 < rowItems.length) focusItem(rowItems[position + 1]!)
        break
      case "ArrowUp":
        if (position > 0) focusItem(rowItems[position - 1]!)
        break
      case "Home":
        if (rowItems.length > 0) focusItem(rowItems[0]!)
        break
      case "End":
        if (rowItems.length > 0) focusItem(rowItems[rowItems.length - 1]!)
        break
      case "ArrowRight": {
        const next = rowItems[position + 1]
        if (item.kind === "header") {
          if (!open[item.section]) toggleOpen(item.section)
          else if (next !== undefined && items[next]!.kind !== "header") focusItem(next)
        } else if (item.kind === "row" && isExpandable(item.file)) {
          if (!item.expanded) onToggleFolder(item.section, item.file)
          else if (next !== undefined && depthOf(next) > item.depth) focusItem(next)
        }
        break
      }
      case "ArrowLeft":
        if (item.kind === "header") {
          if (open[item.section]) toggleOpen(item.section)
        } else if (item.kind === "row" && item.expanded) {
          onToggleFolder(item.section, item.file)
        } else {
          const parent = parentOf(index)
          if (parent >= 0) focusItem(parent)
        }
        break
      case "Enter":
        if (item.kind === "header") toggleOpen(item.section)
        else if (item.kind === "failed") retryFolderChildren(sessionId, item.section, item.dir)
        else if (item.kind === "row") {
          if (isExpandable(item.file)) onToggleFolder(item.section, item.file)
          else if (isSymlinkRow(item.file)) {
            notifyInfo(
              prose`${chip(item.file.path)} is a symbolic link; dux does not follow links in this list.`,
            )
          } else if (!isFolderRow(item.file)) openDiff(item.file.path)
        }
        break
      case " ":
        if (item.kind === "header") toggleOpen(item.section)
        else if (item.kind === "row") onToggle(item.section, item.file.path)
        break
      default:
        handled = false
    }
    if (handled) event.preventDefault()
  }

  const structure = useMemo(() => changesListStructure(items), [items])
  const rowTrees = useMemo(() => {
    const trees = new Map<number, ChangesRowPart[]>()
    for (const part of structure) {
      if (part.kind === "rows") trees.set(part.first, changesRowTree(items, part.first, part.last))
    }
    return trees
  }, [items, structure])
  const baseId = useId()
  const rowsId = (section: ChangesSection) => `${baseId}-${section}-rows`
  const contentsId = (key: string) => `${baseId}-contents-${encodeURIComponent(key)}`

  const renderHolder = (index: number, origin: number) => {
    const item = items[index]!
    return (
      <div
        key={item.key}
        data-item-key={item.key}
        data-item-kind={item.kind}
        // Transparent to the treegrid ARIA hierarchy; only positions the child row.
        role="none"
        aria-hidden={item.kind === "separator" ? true : undefined}
        className={ITEM_SPACING[item.kind]}
        style={{
          position: "absolute",
          top: offsets[index]! - origin,
          left: 0,
          right: 0,
        }}
      >
        {renderItem(item, index)}
      </div>
    )
  }

  const renderItem = (item: ChangesListItem, index: number) => {
    if (item.kind === "separator") return <Separator />
    const section = item.section
    const grid = gridFor(index)
    if (item.kind === "header") {
      const heading = plainFolder ? "Files" : section === "staged" ? "Staged" : "Unstaged"
      const headerRecap = plainFolder
        ? summarizePlainFolder(section, filtered[section], expansions)
        : recap[section]
      const total = plainFolder
        ? summarizePlainFolder(section, changed[section], expansions).count
        : changed[section].reduce((sum, file) => sum + changedFileCount(file), 0)
      return (
        <div
          role="row"
          aria-level={1}
          aria-expanded={open[section]}
          {...gridRowAttrs(grid)}
          className={cn("rounded", ROW_FOCUS)}
        >
          <div role="gridcell">
            <GroupHeader
              heading={heading}
              shown={headerRecap.count}
              total={total}
              recap={headerRecap}
              filtering={filtering}
              open={open[section]}
              controls={rowsId(section)}
              onToggleOpen={() => toggleOpen(section)}
              inTabOrder={grid.active}
            />
          </div>
        </div>
      )
    }
    if (item.kind === "loading") return <LoadingRow depth={item.depth} grid={grid} />
    if (item.kind === "empty") {
      return <EmptyRow depth={item.depth} grid={grid} plainFolder={plainFolder} />
    }
    if (item.kind === "failed") {
      return (
        <FailedRow
          depth={item.depth}
          grid={grid}
          message={item.message}
          onRetry={() => retryFolderChildren(sessionId, section, item.dir)}
        />
      )
    }
    const loadedOpenChildren =
      plainFolder && item.expanded && item.file.kind === "directory" && item.file.file_count === undefined
        ? (expansions.get(folderKey(section, item.file.path))?.children ?? null)
        : null
    const openedCountLabel =
      loadedOpenChildren !== null ? plainFolderChildrenLabel(loadedOpenChildren) : null
    const openedAdditions =
      loadedOpenChildren !== null
        ? loadedOpenChildren.reduce(
            (sum, child) => (child.binary || child.diff_excluded ? sum : sum + child.additions),
            0,
          )
        : 0
    return (
      <FileRow
        file={item.file}
        action={section === "staged" ? "unstage" : "stage"}
        sessionId={sessionId}
        selected={selected[section].has(item.file.path)}
        onToggleSelected={section === "staged" ? toggleStaged : toggleUnstaged}
        onOpenDiff={openDiff}
        onEdit={openFile}
        depth={item.depth}
        expanded={item.expanded}
        refreshError={item.refreshError}
        onRetryFolder={section === "staged" ? retryStaged : retryUnstaged}
        onToggleExpand={section === "staged" ? expandStaged : expandUnstaged}
        contentsId={item.expanded ? contentsId(item.key) : undefined}
        rowIndex={grid.rowIndex}
        active={grid.active}
        needle={query.trim().toLowerCase()}
        writeBlocked={writeBlocked}
        plainFolder={plainFolder}
        openedCountLabel={openedCountLabel}
        openedAdditions={openedAdditions}
      />
    )
  }

  const renderRowParts = (parts: ChangesRowPart[], origin: number): ReactElement[] =>
    parts.flatMap((part) => {
      if (part.kind === "items") {
        return indices
          .filter((index) => index >= part.first && index <= part.last)
          .map((index) => renderHolder(index, origin))
      }
      const top = offsets[part.first]!
      return [
        // Treegrids cannot nest rowgroups: `role="none"` keeps the aria-controls
        // target mounted over the folder's full range while aria-level carries nesting.
        <div
          key={`contents:${part.key}`}
          id={contentsId(part.key)}
          role="none"
          style={{
            position: "absolute",
            top: top - origin,
            left: 0,
            right: 0,
            height: offsets[part.last + 1]! - top,
          }}
        >
          {renderRowParts(part.parts, top)}
        </div>,
      ]
    })

  return (
    <ScrollArea
      className="min-h-0 flex-1"
      viewportRef={attachViewport}
      onViewportScroll={(event) => {
        setScrollTop(event.currentTarget.scrollTop)
        // Tracked here too: cheap, and covers an inert ResizeObserver.
        setViewportHeight(event.currentTarget.clientHeight)
      }}
    >
      <div className="flex flex-col gap-1 p-3">
        {!hasChanges ? (
          <EmptyState
            size="section"
            icon={<Check />}
            title="No changes"
            description={branchGit ? "This worktree is clean." : "This folder is clean."}
          />
        ) : null}
        {hasChanges && filtering && !hasMatches ? (
          <EmptyState
            size="section"
            icon={<Search />}
            title="No matching files"
            description={
              plainFolder ? (
                <>No file matches <InlineCode>{query.trim()}</InlineCode>.</>
              ) : (
                <>No changed file matches <InlineCode>{query.trim()}</InlineCode>.</>
              )
            }
          />
        ) : null}
        {items.length > 0 ? (
          // Interactive widgets inside nested rows require ARIA treegrid rather than tree.
          <div
            ref={listRef}
            role="treegrid"
            aria-label={plainFolder ? "Files" : "Changed files"}
            aria-rowcount={rowItems.length}
            onKeyDown={onGridKeyDown}
            style={{ position: "relative", height: offsets[items.length] }}
            onFocus={(event) => {
              const holder = (event.target as HTMLElement).closest?.(
                "[data-item-key]",
              ) as HTMLElement | null
              // Focus inside a portaled row menu bubbles here with no holder; keep its pin.
              if (holder && listRef.current?.contains(holder)) {
                setFocusedKey(holder.dataset.itemKey ?? null)
                const heldKey = holder.dataset.itemKey
                if (heldKey) {
                  lastFocus.current = {
                    key: heldKey,
                    index: items.findIndex((item) => item.key === heldKey),
                  }
                }
                if (holder.dataset.itemKind !== "separator") {
                  setActiveKey(holder.dataset.itemKey ?? null)
                }
              }
            }}
            onBlur={(event) => {
              const next = event.relatedTarget as HTMLElement | null
              if (next && listRef.current?.contains(next)) return
              // Keep the last focused row when blur has no target (row unmounted or
              // window blurred) so the effect above can restore focus to a survivor.
              if (next && !next.closest?.('[data-slot="dropdown-menu-content"]')) {
                lastFocus.current = null
              }
              // Keep the row pinned while focus is in its portaled menu (unmounting
              // the row closes the menu); blur leaving the menu bubbles back here.
              if (next?.closest?.('[data-slot="dropdown-menu-content"]')) return
              setFocusedKey(null)
            }}
          >
            {structure.map((part) => {
              if (part.kind !== "rows") {
                return indices.includes(part.index)
                  ? renderHolder(part.index, 0)
                  : null
              }
              const top = offsets[part.first]!
              return (
                <div
                  key={`rows:${part.section}`}
                  id={rowsId(part.section)}
                  role="rowgroup"
                  aria-label={
                    plainFolder
                      ? "Files"
                      : part.section === "staged"
                        ? "Staged files"
                        : "Unstaged files"
                  }
                  style={{
                    position: "absolute",
                    top,
                    left: 0,
                    right: 0,
                    height: offsets[part.last + 1]! - top,
                  }}
                >
                  {renderRowParts(rowTrees.get(part.first) ?? [], top)}
                </div>
              )
            })}
          </div>
        ) : null}
      </div>
    </ScrollArea>
  )
}

// A terminal row has no changes of its own, so a selected one is told so rather
// than "nothing selected".
function noAgentScreen(why: "nothing" | "terminal"): ReactElement {
  return (
    <EmptyState
      size="page"
      icon={<MousePointerClick />}
      title={proseText(changesEmptyTitleProse(why))}
      description={proseText(changesEmptyHintProse())}
    />
  )
}

function changesBodyInstead(
  sessionId: string,
  session: SessionView | undefined,
  changes: ChangesSlice,
): ReactElement | null {
  const quietReason = session ? changesQuietReason(session.workspace) : null
  if (quietReason !== null) {
    const folder = session ? folderWorkspace(session.workspace) : null
    return (
      <EmptyState
        size="page"
        icon={<FolderOpen />}
        title="No changes to show"
        description={
          folder
            ? [quietReason, <div key="folder" className="font-mono break-all">{folder.folder_label}</div>]
            : quietReason
        }
      />
    )
  }

  const plainFolder = session ? isPlainFolderChanges(session.workspace) : false
  const slice = changes.sessionId === sessionId ? changes : null
  const phase = slice?.phase ?? "loading"
  if (phase === "loading" || phase === "idle") {
    return (
      <EmptyState
        size="page"
        icon={<Spinner size="md" />}
        title={plainFolder ? "Loading files…" : "Loading changes…"}
        description={
          plainFolder ? "Fetching this folder's files." : "Fetching this session's changes."
        }
      />
    )
  }
  if (phase !== "error") return null

  const errorBody =
    slice?.error !== null && slice?.error !== undefined ? (
      typeof slice.error === "string" ? (
        slice.error
      ) : (
        <>{renderProse(slice.error)}</>
      )
    ) : plainFolder ? (
      "The folder's files couldn't be loaded."
    ) : (
      "The changed files couldn't be loaded."
    )

  if (slice?.errorKind === "refused") {
    return (
      <EmptyState
        size="page"
        icon={<FolderOpen />}
        title="No changes to show"
        description={errorBody}
      />
    )
  }

  if (slice?.errorKind === "in-the-way") {
    return (
      <EmptyState
        size="page"
        icon={<Spinner size="md" />}
        title="No changes to show"
        description={errorBody}
      />
    )
  }

  return (
    <EmptyState
      size="page"
      icon={<TriangleAlert />}
      title={plainFolder ? "Couldn't load files" : "Couldn't load changes"}
      description={errorBody}
      actions={
        slice?.errorKind === "fault" ? undefined : (
          <RetryButton label="Refresh" onRetry={() => refreshChanges()} />
        )
      }
    />
  )
}

// Memoized with selective store subscriptions so parent ticks and keystrokes do not re-render the list.
export const ChangedFiles = memo(function ChangedFiles() {
  const changes = useDuxSelector(selectChanges)
  const selectedSessionId = useDuxSelector(selectSelectedSessionId)
  const terminalSelected = useDuxSelector(selectTerminalSelected)
  const selectedSession = useDuxSelector((state) =>
    state.spine?.sessions.find((session) => session.id === state.selectedSessionId),
  )
  const workspace = selectedSession?.workspace
  const plainFolder = workspace ? isPlainFolderChanges(workspace) : false
  const isMobile = useIsMobile()
  const expansions = useExpansions(selectedSessionId ?? "")
  const controller = useChangedFilesController(
    selectedSessionId,
    changes,
    expansions,
    plainFolder,
  )
  const changeBlock = useAgentChangeBlockSelective(selectedSessionId)
  const driver = useRowDriverLabel(
    selectedSessionId === null ? null : { sessionId: selectedSessionId },
  )
  const writeBlocked = changeBlock === null ? null : agentChangeBlockReason(changeBlock, driver)
  // Include idle paths so the confirm dialog can explain why they are skipped.
  const discardPaths = useMemo(() => {
    const { acting, idle } = actingPaths(
      controller.selected.unstaged,
      controller.actionable.unstaged,
      discardActsOn,
    )
    return [...acting, ...idle]
  }, [controller.selected.unstaged, controller.actionable.unstaged])
  const { uncheckUnder } = controller
  const toggleFolderRow = useCallback(
    (section: "staged" | "unstaged", file: ChangedFileView) => {
      if (!selectedSessionId) return
      if (expansionsFor(selectedSessionId).has(folderKey(section, file.path))) {
        uncheckUnder(section, file.path)
      }
      toggleFolder(selectedSessionId, section, file)
    },
    [selectedSessionId, uncheckUnder],
  )
  const liveSlice = changes.sessionId === selectedSessionId ? changes : null
  useEffect(() => {
    if (!selectedSessionId || !liveSlice || liveSlice.phase !== "loaded") return
    reconcileFolders(selectedSessionId, liveSlice.staged, liveSlice.unstaged, {
      refetchAll: plainFolder,
    })
  }, [selectedSessionId, liveSlice, plainFolder])

  const bodyInstead = selectedSessionId
    ? changesBodyInstead(selectedSessionId, selectedSession, changes)
    : null
  const listReplaced = bodyInstead !== null
  const { discarding: discardOpen, closeDiscard } = controller
  useEffect(() => {
    if (listReplaced && discardOpen) closeDiscard()
  }, [listReplaced, discardOpen, closeDiscard])

  if (!selectedSessionId) return noAgentScreen(terminalSelected ? "terminal" : "nothing")

  const branchGit = workspace ? supportsBranchGit(workspace) : true
  const gitBlocked = workspace ? changesGitBlockedReason(workspace) : null
  const editorBlocked = workspace ? directoryGoneReason(workspace) : null
  const branchShown = workspace ? branchShownWithoutCheckout(workspace) : null
  const folder = workspace ? folderWorkspace(workspace) : null
  const {
    changed,
    actionable,
    filtered,
    recap,
    query,
    filtering,
    selected,
    selectedCounts,
    anySelected,
    visibleCount,
    allVisibleChecked,
    busy,
    discarding,
    setQuery,
    toggleOne,
    toggleVisible,
    clearSelection,
    openDiscard: openDiscardMany,
    closeDiscard: closeDiscardMany,
    runBulk,
    runDiscardMany,
  } = controller
  const hasChanges = changed.staged.length > 0 || changed.unstaged.length > 0
  const sessionId: string = selectedSessionId

  return (
    <>
      <Card className="h-full rounded-none border-0 ring-0">
        <ChangesHeader
          sessionId={sessionId}
          // Suppress stale slice data while a quiet/loading/error body replaces the list.
          stagedCount={bodyInstead ? 0 : changed.staged.length}
          recap={bodyInstead || plainFolder ? NO_RECAP : recap.all}
          branchGit={branchGit}
          plainFolder={plainFolder}
          isMobile={isMobile}
          gitBlocked={gitBlocked}
          editorBlocked={editorBlocked}
          changeBlock={changeBlock}
        />
        <CardContent className="flex min-h-0 flex-1 flex-col p-0">
          {branchShown !== null ? <NoBranchCheckedOut branch={branchShown} /> : null}
          {bodyInstead}
          {!bodyInstead && plainFolder && !hasChanges ? (
            <EmptyState
              size="page"
              icon={<FolderOpen />}
              title="No files yet"
              description={
                folder
                  ? [
                      "Files the agent creates in this folder show up here.",
                      <div key="folder" className="font-mono break-all">
                        {folder.folder_label}
                      </div>,
                    ]
                  : "Files the agent creates in this folder show up here."
              }
            />
          ) : null}
          {!bodyInstead && hasChanges ? (
            <div className="border-b p-2">
              <SearchField
                value={query}
                onChange={setQuery}
                label={plainFolder ? "Filter files" : "Filter changed files"}
                placeholder={plainFolder ? "Filter files…" : "Filter changed files…"}
                escape="clears"
              />
            </div>
          ) : null}
          {!bodyInstead && anySelected ? (
            <BulkToolbar
              selected={selected}
              counts={selectedCounts}
              busy={busy}
              visibleCount={visibleCount}
              allVisibleChecked={allVisibleChecked}
              onRunBulk={(verb) => void runBulk(verb)}
              onDiscard={openDiscardMany}
              onToggleVisible={toggleVisible}
              onClear={clearSelection}
              writeBlocked={writeBlocked}
              plainFolder={plainFolder}
            />
          ) : null}
          {bodyInstead || (plainFolder && !hasChanges) ? null : (
            <ChangesList
              expansions={expansions}
              changed={changed}
              filtered={filtered}
              recap={recap}
              selected={selected}
              sessionId={sessionId}
              query={query}
              filtering={filtering}
              branchGit={branchGit}
              plainFolder={plainFolder}
              onToggle={toggleOne}
              onToggleFolder={toggleFolderRow}
              writeBlocked={writeBlocked}
            />
          )}
        </CardContent>
      </Card>
      <ConfirmDiscardFilesDialog
        // Never over a body that replaced the list, even for the one render
        // before the effect above closes it.
        open={discarding && !listReplaced}
        plainFolder={plainFolder}
        sessionId={sessionId}
        paths={discardPaths}
        unstaged={actionable.unstaged}
        onCancel={closeDiscardMany}
        onConfirm={(paths, confirmations) => runDiscardMany(paths, confirmations)}
      />
    </>
  )
})

function NoBranchCheckedOut({ branch }: { branch: string }) {
  return (
    <Notice
      shape="strip"
      tone="warning"
      icon={GitBranch}
      title="No branch checked out"
      placement="under-card-header"
      data-testid="no-branch-checked-out"
    >
      dux keeps showing <InlineCode>{branch}</InlineCode> until one is checked
      out again.
    </Notice>
  )
}

function selectChanges(state: DuxState): ChangesSlice {
  return state.changes
}

function selectTerminalSelected(state: DuxState): boolean {
  return state.selectedTarget?.kind === "terminal"
}

function selectSelectedSessionId(state: DuxState): string | null {
  return state.selectedSessionId
}
