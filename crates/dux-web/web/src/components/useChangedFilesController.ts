import { useCallback, useMemo, useState } from "react"
import {
  filterChangedFiles,
  mergeChangedFilesRecaps,
  actingPaths,
  reconcileSelection,
  summarizeChangedFiles,
  type ChangedFileSelection,
  type ChangedFilesRecap,
} from "@/lib/changedFiles"
import { NO_EXPANSIONS, loadedChildren, type Expansions } from "@/lib/changesTree"
import { refreshExpandedParents } from "@/lib/changesExpansion"
import { formatRegularCount } from "@/lib/formatRegularCount"
import {
  git,
  type BatchResult,
  type DiscardConfirmation,
  type DiscardManyFailure,
  type DiscardManyStopped,
} from "@/lib/git"
import { ReplyError, errorNotice } from "@/lib/jsonRequest"
import { notifyError, notifyInfo, notifySuccess, notifyWarning, type Notice } from "@/lib/notify"
import { chip, endProse, joinProse, prose, type Prose } from "@/lib/prose"
import {
  bulkLeftOutNotice,
  discardLeftOutReason,
  discardOutcome,
  leftOutNotice,
  plainDiscardOutcome,
  selectedFileCount,
  stageLeftOutReason,
} from "@/lib/discardOutcome"
import { discardActsOn, stageActsOn } from "@/lib/changedFiles"
import {
  discardManyFailureAnswer,
  reconcileChanges,
  type ChangesSlice,
  type ConfirmAnswer,
} from "@/lib/store"
import type { ChangedFileView } from "@/lib/types"

export type ChangesBulkVerb = "stage" | "unstage"
export type ChangesBusyAction = ChangesBulkVerb | "discard" | null

interface ScopedSearch {
  sessionId: string
  query: string
}

interface ScopedSelection extends ChangedFileSelection {
  sessionId: string
}

interface ChangedFilesModel {
  changed: { staged: ChangedFileView[]; unstaged: ChangedFileView[] }
  // Top-level listing rows plus rows loaded under expanded folders.
  actionable: { staged: ChangedFileView[]; unstaged: ChangedFileView[] }
  filtered: { staged: ChangedFileView[]; unstaged: ChangedFileView[] }
  recap: {
    staged: ChangedFilesRecap
    unstaged: ChangedFilesRecap
    all: ChangedFilesRecap
  }
  query: string
  filtering: boolean
  selected: ChangedFileSelection
  anySelected: boolean
  visibleStaged: string[]
  visibleUnstaged: string[]
  visibleCount: number
  allVisibleChecked: boolean
}

function emptySelection(): ChangedFileSelection {
  return { staged: new Set(), unstaged: new Set() }
}

// Never mutated: every edit copies the sets first (see `editSelection`).
const EMPTY_SELECTION: ChangedFileSelection = emptySelection()
const EMPTY_FILES: ChangedFileView[] = []

// Memoized per slice so UI-only re-renders (busy/dialog) skip O(N) work on large listings.
function useChangedFilesModel(
  selectedSessionId: string | null,
  changes: ChangesSlice,
  search: ScopedSearch,
  selection: ScopedSelection,
  expansions: Expansions,
): ChangedFilesModel {
  const query = search.sessionId === selectedSessionId ? search.query : ""
  const slice = changes.sessionId === selectedSessionId ? changes : null
  const stagedSource = slice?.staged ?? EMPTY_FILES
  const unstagedSource = slice?.unstaged ?? EMPTY_FILES
  const changed = useMemo(
    () => ({ staged: stagedSource, unstaged: unstagedSource }),
    [stagedSource, unstagedSource],
  )
  const filtered = useMemo(
    () => ({
      staged: filterChangedFiles(stagedSource, query),
      unstaged: filterChangedFiles(unstagedSource, query),
    }),
    [stagedSource, unstagedSource, query],
  )
  const recap = useMemo(() => {
    const staged = summarizeChangedFiles(filtered.staged)
    const unstaged = summarizeChangedFiles(filtered.unstaged)
    return { staged, unstaged, all: mergeChangedFilesRecaps(staged, unstaged) }
  }, [filtered])
  const actionable = useMemo(
    () =>
      expansions.size === 0
        ? changed
        : {
            staged: [
              ...changed.staged,
              ...loadedChildren(expansions, "staged", changed.staged),
            ],
            unstaged: [
              ...changed.unstaged,
              ...loadedChildren(expansions, "unstaged", changed.unstaged),
            ],
          },
    [changed, expansions],
  )
  const scopedSelection: ChangedFileSelection =
    selection.sessionId === selectedSessionId ? selection : EMPTY_SELECTION
  const selected = useMemo(
    () => reconcileSelection(scopedSelection, actionable),
    [scopedSelection, actionable],
  )
  const visible = useMemo(() => {
    const shown = (section: "staged" | "unstaged") => [
      ...filtered[section].map((file) => file.path),
      ...loadedChildren(expansions, section, filtered[section]).map((file) => file.path),
    ]
    const visibleStaged = shown("staged")
    const visibleUnstaged = shown("unstaged")
    const visibleCount = visibleStaged.length + visibleUnstaged.length
    const allVisibleChecked =
      visibleCount > 0 &&
      visibleStaged.every((path) => selected.staged.has(path)) &&
      visibleUnstaged.every((path) => selected.unstaged.has(path))
    return { visibleStaged, visibleUnstaged, visibleCount, allVisibleChecked }
  }, [filtered, selected, expansions])

  return {
    changed,
    actionable,
    filtered,
    recap,
    query,
    filtering: query.trim() !== "",
    selected,
    anySelected: selected.staged.size > 0 || selected.unstaged.size > 0,
    ...visible,
  }
}

function bulkResultToast(
  verb: ChangesBulkVerb,
  result: BatchResult,
  rows: readonly ChangedFileView[],
): void {
  const past = verb === "stage" ? "staged" : "unstaged"
  const notice = verb === "stage" ? leftOutNotice(result) : null
  // Clean stage/unstage stays silent: rows moving between sections is the feedback.
  if (result.refused.length === 0) {
    if (notice) notifyInfo(notice)
    return
  }
  if (result.said !== undefined) {
    const said: Prose = typeof result.said === "string" ? [result.said] : result.said
    const parts: Prose[] = [said]
    if (notice) parts.push([notice])
    notifyWarning(joinProse(parts, " "))
    return
  }
  const done = selectedFileCount(new Set(result.done), rows)
  const reasons = result.reasons ?? {}
  const gone = result.refused.filter((path) => reasons[path] === undefined)
  const refused = result.refused.filter((path) => reasons[path] !== undefined)
  const parts: Prose[] = [prose`${formatRegularCount(done, "file")} ${past}.`]
  if (gone.length > 0) {
    parts.push(
      prose`${formatRegularCount(gone.length, "file")} had already left the list, starting with ${chip(gone[0]!)}.`,
    )
  }
  if (refused.length > 0) {
    parts.push(
      prose`${formatRegularCount(refused.length, "file")} could not be ${past}, starting with ${chip(refused[0]!)}.`,
    )
  }
  if (notice) parts.push([notice])
  notifyWarning(joinProse(parts, " "))
}

function discardResultToast(
  result: {
    done: string[]
    // The server's count of what each done folder actually took.
    deleted?: Record<string, number>
    failed: DiscardManyFailure[]
    stopped?: DiscardManyStopped
  },
  rows: readonly ChangedFileView[],
  plainFolder: boolean,
  uniqueReasons: readonly Notice[] = [],
): void {
  // Fallback for paths already gone from the listing: describe as a plain file.
  const byPath = new Map(rows.map((row) => [row.path, row]))
  const doneRows = result.done.map(
    (path) =>
      byPath.get(path) ?? {
        path,
        status: plainFolder ? "?" : "M",
        additions: 0,
        deletions: 0,
        binary: false,
        diff_excluded: false,
      },
  )
  const outcome = () =>
    plainFolder ? plainDiscardOutcome(doneRows) : discardOutcome(doneRows, result.deleted)
  if (result.stopped) {
    const { message, said, unsent } = result.stopped
    const why = said ?? message
    notifyError(
      prose`${outcome()} The other ${formatRegularCount(
        unsent,
        "row",
      )} ${unsent === 1 ? "was" : "were"} not discarded. ${why}`,
    )
    return
  }
  if (result.failed.length === 0) {
    notifySuccess(outcome())
    return
  }
  if (uniqueReasons.length > 0) {
    const reasons = joinProse(
      uniqueReasons.map((reason) => endProse(typeof reason === "string" ? [reason] : reason)),
      " ",
    )
    notifyWarning(
      prose`${outcome()} ${formatRegularCount(
        result.failed.length,
        "row",
      )} could not be discarded. ${reasons}`,
    )
    return
  }
  const first = result.failed[0]!
  notifyWarning(
    first.said
      ? prose`${outcome()} ${formatRegularCount(
          result.failed.length,
          "row",
        )} could not be discarded: ${first.said}`
      : prose`${outcome()} ${formatRegularCount(
          result.failed.length,
          "row",
        )} could not be discarded, starting with ${chip(first.path)}: ${first.message}`,
  )
}

interface BulkTransaction {
  verb: ChangesBulkVerb
  sessionId: string
  paths: string[]
  rows: readonly ChangedFileView[]
  dropActed: (section: "staged" | "unstaged", paths: string[]) => void
}

// Returns false if the request threw, so callers skip follow-up notices.
async function runBulkTransaction({
  verb,
  sessionId,
  paths,
  rows,
  dropActed,
}: BulkTransaction): Promise<boolean> {
  const section = verb === "stage" ? "unstaged" : "staged"
  const fallback = `could not ${verb} the files`
  try {
    const result =
      verb === "stage"
        ? await git.stageMany(sessionId, paths)
        : await git.unstageMany(sessionId, paths)
    dropActed(section, paths)
    if (result.refused.length > 0) {
      void reconcileChanges(sessionId, { force: false })
      if (result.done.length > 0) refreshExpandedParents(sessionId, section, result.done)
    }
    bulkResultToast(verb, result, rows)
    return true
  } catch (error) {
    if (error instanceof ReplyError) {
      const notice = errorNotice(error, fallback)
      if (error.kind === "partly-done") {
        dropActed(section, paths)
        void reconcileChanges(sessionId, { force: false })
        notifyWarning(notice)
        return true
      }
      if (error.reason === "changed" && error.subject === "paths") {
        dropActed(section, paths)
        void reconcileChanges(sessionId)
        notifyInfo(notice)
        return false
      }
      if (error.reason === "in-the-way") {
        notifyWarning(notice)
        return false
      }
      if (error.kind === "failed" || error.unsure) {
        void reconcileChanges(sessionId)
      }
      notifyError(notice)
      return false
    }
    notifyError(errorNotice(error, fallback))
    return false
  }
}

interface DiscardTransaction {
  sessionId: string
  paths: string[]
  // What each folder was when the dialog opened, which is what was confirmed.
  confirmations: Readonly<Record<string, DiscardConfirmation>>
  rows: readonly ChangedFileView[]
  plainFolder: boolean
  dropActed: (section: "unstaged", paths: string[]) => void
}

async function runDiscardTransaction({
  sessionId,
  paths,
  confirmations,
  rows,
  plainFolder,
  dropActed,
  leftOut,
}: DiscardTransaction & { leftOut: readonly Prose[] }): Promise<ConfirmAnswer> {
  const result = plainFolder
    ? await git.discardPlainMany(sessionId, paths)
    : await git.discardMany(sessionId, paths, confirmations)
  if (result.done.length === 0) {
    const { answer, reconcile } = discardManyFailureAnswer(sessionId, {
      paths,
      rows,
      plainFolder,
      failed: result.failed,
      stopped: result.stopped,
    })
    if (reconcile) void reconcileChanges(sessionId)
    return answer
  }
  const partialFailure =
    result.failed.length > 0
      ? discardManyFailureAnswer(sessionId, {
          paths: result.failed.map((entry) => entry.path),
          rows,
          plainFolder,
          failed: result.failed,
        })
      : null
  if (partialFailure?.reconcile) void reconcileChanges(sessionId)
  // On early stop, uncheck only completed rows so unsent ones stay selected.
  dropActed("unstaged", result.stopped ? result.done : paths)
  refreshExpandedParents(sessionId, "unstaged", result.done)
  discardResultToast(result, rows, plainFolder, partialFailure?.uniqueReasons)
  const notice = result.stopped === undefined ? bulkLeftOutNotice(leftOut) : null
  if (notice) notifyInfo(notice)
  return { kind: "went" }
}

function leftOutReasons(
  selected: ReadonlySet<string>,
  rows: readonly ChangedFileView[],
  reason: (file: ChangedFileView) => Prose | null,
): Prose[] {
  if (selected.size === 0) return []
  return rows.flatMap((file) => {
    if (!selected.has(file.path)) return []
    const why = reason(file)
    return why === null ? [] : [why]
  })
}

export function useChangedFilesController(
  selectedSessionId: string | null,
  changes: ChangesSlice,
  expansions: Expansions = NO_EXPANSIONS,
  plainFolder = false,
) {
  const [search, setSearch] = useState<ScopedSearch>({ sessionId: "", query: "" })
  const [selection, setSelection] = useState<ScopedSelection>({
    sessionId: "",
    ...emptySelection(),
  })
  const [busy, setBusy] = useState<ChangesBusyAction>(null)
  const [discarding, setDiscarding] = useState(false)
  const sessionId = selectedSessionId ?? ""
  const model = useChangedFilesModel(
    selectedSessionId,
    changes,
    search,
    selection,
    expansions,
  )

  // Prune vanished paths from selection once loaded so they do not return
  // checked later; adjusted during render per React's derived-state pattern.
  const listingLoaded =
    changes.sessionId === selectedSessionId && changes.phase === "loaded"
  if (
    listingLoaded &&
    selectedSessionId &&
    selection.sessionId === selectedSessionId &&
    model.selected !== selection
  ) {
    setSelection({
      sessionId: selectedSessionId,
      staged: model.selected.staged,
      unstaged: model.selected.unstaged,
    })
  }

  const editSelection = useCallback(
    (mutate: (next: ChangedFileSelection) => void): void => {
      setSelection((previous) => {
        const base = previous.sessionId === sessionId ? previous : emptySelection()
        const next = {
          staged: new Set(base.staged),
          unstaged: new Set(base.unstaged),
        }
        mutate(next)
        return { sessionId, ...next }
      })
    },
    [sessionId],
  )

  const uncheckUnder = useCallback(
    (section: "staged" | "unstaged", folder: string): void => {
      const inside = `${folder}/`
      editSelection((next) => {
        for (const path of [...next[section]]) {
          if (path.startsWith(inside)) next[section].delete(path)
        }
      })
    },
    [editSelection],
  )

  const dropActed = (
    section: "staged" | "unstaged",
    paths: string[],
  ): void => {
    editSelection((next) => {
      for (const path of paths) next[section].delete(path)
    })
  }

  // Memoized per session (unlike toggleVisible) because memoized rows receive it.
  const toggleOne = useCallback(
    (section: "staged" | "unstaged", path: string): void => {
      editSelection((next) => {
        if (next[section].has(path)) next[section].delete(path)
        else next[section].add(path)
      })
    },
    [editSelection],
  )

  function toggleVisible(): void {
    const wanted = !model.allVisibleChecked
    editSelection((next) => {
      for (const path of model.visibleStaged) {
        if (wanted) next.staged.add(path)
        else next.staged.delete(path)
      }
      for (const path of model.visibleUnstaged) {
        if (wanted) next.unstaged.add(path)
        else next.unstaged.delete(path)
      }
    })
  }

  async function runBulk(verb: ChangesBulkVerb): Promise<void> {
    const section = verb === "stage" ? "unstaged" : "staged"
    const { actionable } = model
    const paths = actingPaths(
      model.selected[section],
      verb === "stage" ? actionable.unstaged : actionable.staged,
      verb === "stage" ? stageActsOn : () => true,
    ).acting
    if (busy !== null || paths.length === 0) return
    const leftOut =
      verb === "stage"
        ? leftOutReasons(model.selected.unstaged, actionable.unstaged, stageLeftOutReason)
        : []
    setBusy(verb)
    try {
      const ran = await runBulkTransaction({
        verb,
        sessionId,
        paths,
        rows: verb === "stage" ? actionable.unstaged : actionable.staged,
        dropActed,
      })
      const notice = ran ? bulkLeftOutNotice(leftOut) : null
      if (notice) notifyInfo(notice)
    } finally {
      setBusy(null)
    }
  }

  async function runDiscardMany(
    paths: string[],
    confirmations: Readonly<Record<string, DiscardConfirmation>>,
  ): Promise<ConfirmAnswer> {
    if (busy !== null || paths.length === 0) return { kind: "went" }
    const leftOut = leftOutReasons(
      model.selected.unstaged,
      model.actionable.unstaged,
      discardLeftOutReason,
    )
    setBusy("discard")
    try {
      return await runDiscardTransaction({
        sessionId,
        paths,
        confirmations,
        rows: model.actionable.unstaged,
        plainFolder,
        dropActed,
        leftOut,
      })
    } finally {
      setBusy(null)
    }
  }

  return {
    ...model,
    selectedCounts: {
      staged: selectedFileCount(
        new Set(actingPaths(model.selected.staged, model.actionable.staged, () => true).acting),
        model.actionable.staged,
      ),
      unstaged: selectedFileCount(
        new Set(
          actingPaths(model.selected.unstaged, model.actionable.unstaged, stageActsOn).acting,
        ),
        model.actionable.unstaged,
        stageActsOn,
      ),
      discard: plainFolder
        ? actingPaths(model.selected.unstaged, model.actionable.unstaged, discardActsOn).acting
            .length
        : selectedFileCount(
            new Set(
              actingPaths(model.selected.unstaged, model.actionable.unstaged, discardActsOn)
                .acting,
            ),
            model.actionable.unstaged,
            discardActsOn,
          ),
    },
    busy,
    discarding,
    setQuery: (query: string) => setSearch({ sessionId, query }),
    toggleOne,
    toggleVisible,
    uncheckUnder,
    clearSelection: () => setSelection({ sessionId, ...emptySelection() }),
    openDiscard: () => setDiscarding(true),
    closeDiscard: () => setDiscarding(false),
    runBulk,
    runDiscardMany,
  }
}
