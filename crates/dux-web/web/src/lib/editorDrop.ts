// Pure file-tree drop orchestration and toast wording; separate from `fileDrop.ts`
// because tree drops save directly into a folder and never paste into a PTY.

import {
  MAX_NAMED_FILES,
  NOT_SENT_SAME_REASON,
  asClauseProse,
  dragCarriesFiles,
  dropRefusalReason,
} from "./fileDrop"
import type { DropToast } from "./fileDrop"
import { FileDropApiError, isPerFileDropRefusal } from "./fileDropApi"
import { chip, endProse, joinProse, type Prose, prose, proseText } from "./prose"

export type EditorDropOutcome =
  // `savedName` differs from `requestedName` when the server suffixed a collision.
  | { kind: "saved"; requestedName: string; savedName: string }
  | { kind: "refused"; requestedName: string; reason: string | Prose }

export function editorDropDirLabel(dir: string): string {
  return dir === "" ? "the worktree root" : dir
}

function dirProse(dir: string): Prose {
  return dir === "" ? [editorDropDirLabel(dir)] : [chip(dir)]
}

function toast(tone: DropToast["tone"], sentence: Prose): DropToast {
  return { tone, sticky: false, prose: sentence, message: proseText(sentence) }
}

function reasonList(
  refused: { requestedName: string; reason: string | Prose }[],
): Prose {
  const named = joinProse(
    refused
      .slice(0, MAX_NAMED_FILES)
      .map((r) => prose`${chip(r.requestedName)} (${asClauseProse(r.reason)})`),
    ", ",
  )
  const rest = refused.length - MAX_NAMED_FILES
  return rest > 0 ? prose`${named} and ${rest} more` : named
}

function renameNote(
  saved: { requestedName: string; savedName: string }[],
): Prose {
  const renamed = saved.filter((s) => s.requestedName !== s.savedName)
  if (renamed.length === 0) return []
  const pairs = joinProse(
    renamed
      .slice(0, MAX_NAMED_FILES)
      .map((r) => prose`${chip(r.requestedName)} was saved as ${chip(r.savedName)}`),
    ", ",
  )
  const rest = renamed.length - MAX_NAMED_FILES
  const tail = rest > 0 ? ` and ${rest} more` : ""
  return prose` ${pairs}${tail}.`
}

// Builds the single drop toast; all outcomes stay `sticky: false` because saved
// files are visible in the refreshed tree and refused files never left disk.
export function editorDropToast(
  outcomes: EditorDropOutcome[],
  dir: string,
): DropToast {
  const saved = outcomes.filter((o) => o.kind === "saved")
  const refused = outcomes.filter((o) => o.kind === "refused")
  const where = dirProse(dir)

  if (saved.length === 0) {
    if (refused.length === 1) {
      return toast(
        "error",
        endProse(
          prose`Could not save ${chip(refused[0].requestedName)}: ${refused[0].reason}`,
        ),
      )
    }
    return toast(
      "error",
      endProse(
        prose`Could not save any of the ${refused.length} dropped files. ${reasonList(refused)}`,
      ),
    )
  }

  if (refused.length > 0) {
    return toast(
      "warning",
      prose`Saved ${saved.length} of ${outcomes.length} files to ${where}. ${endProse(prose`Refused: ${reasonList(refused)}`)}${renameNote(saved)}`,
    )
  }

  if (saved.length === 1) {
    const one = saved[0]
    return toast(
      "success",
      one.requestedName === one.savedName
        ? prose`Saved ${chip(one.savedName)} to ${where}.`
        : prose`Saved ${chip(one.requestedName)} to ${where} as ${chip(one.savedName)}.`,
    )
  }
  return toast(
    "success",
    prose`Saved ${saved.length} files to ${where}.${renameNote(saved)}`,
  )
}

// Browser folder drops either appear in `files` as unreadable entries or are
// omitted altogether; separating them handles both shapes.
export interface DroppedItems {
  files: File[]
  folders: string[]
}

/// The subset of `DataTransferItem` this needs, so the sorting is testable
/// without a `DataTransfer` (jsdom builds none).
export interface DroppedItemLike {
  kind: string
  webkitGetAsEntry?: () => { isDirectory: boolean; name: string } | null
}

// Removes directories from `files` by name (not index, since non-file items
// shift `items`); browsers without `webkitGetAsEntry` keep all entries as files.
export function classifyDroppedItems(
  files: readonly File[],
  items: readonly DroppedItemLike[] | undefined,
): DroppedItems {
  const folders: string[] = []
  for (const item of items ?? []) {
    if (item.kind !== "file" || item.webkitGetAsEntry === undefined) continue
    let entry: { isDirectory: boolean; name: string } | null
    try {
      entry = item.webkitGetAsEntry()
    } catch {
      // An item that refuses to describe itself is left to the file list.
      continue
    }
    if (entry !== null && entry.isDirectory) folders.push(entry.name)
  }
  const folderNames = new Set(folders)
  return { files: files.filter((f) => !folderNames.has(f.name)), folders }
}

/// The little of a drag event this module reads, so the guard below is
/// testable without a DOM. A React `DragEvent` satisfies it structurally.
export interface DragEventLike {
  dataTransfer: { types: readonly string[]; dropEffect?: string } | null
  preventDefault: () => void
}

// Ancestor fallback preventing the browser from navigating away on a missed
// file drop (real tree targets call `stopPropagation`); returns true if handled.
export function swallowMissedFileDrop(e: DragEventLike): boolean {
  if (!dragCarriesFiles(e.dataTransfer?.types)) return false
  e.preventDefault()
  if (e.dataTransfer) e.dataTransfer.dropEffect = "none"
  return true
}

/// Everything [`performTreeDrop`] needs from the outside, injected so the
/// composition is testable without a server, a store or a rendered tree.
export interface TreeDropDeps {
  upload: (file: File, dir: string) => Promise<{ saved_name: string }>
  revalidateDirs: (dirs: string[]) => void
  refreshSearchIndex: () => Promise<void>
  reportBusy: (message: Prose) => void
  reportFinal: (toast: DropToast) => void
}

// Uploads sequentially (respecting server concurrency permits and drop order),
// stopping early when a refusal would answer the rest of the batch the same way;
// refreshes tree/search if any file saved.
export async function performTreeDrop(
  dir: string,
  dropped: DroppedItems,
  deps: TreeDropDeps,
): Promise<void> {
  const { files, folders } = dropped
  const where = dirProse(dir)

  if (files.length === 0 && folders.length === 0) {
    deps.reportFinal(
      toast("error", [
        "Nothing came through in that drop. If you dropped a folder, drop the " +
          "files inside it instead.",
      ]),
    )
    return
  }

  const outcomes: EditorDropOutcome[] = folders.map((name) => ({
    kind: "refused" as const,
    requestedName: name,
    reason: "dux cannot take a folder, drop its files",
  }))

  // Reported per file to show progress and re-arm `notifyBusy`'s leak guard on
  // slow or multi-file drops.
  const total = files.length
  for (const [i, file] of files.entries()) {
    deps.reportBusy(
      total === 1
        ? prose`Saving ${chip(file.name)} to ${where}…`
        : prose`Saving ${chip(file.name)} to ${where} (${i + 1} of ${total})…`,
    )
    try {
      const saved = await deps.upload(file, dir)
      outcomes.push({
        kind: "saved",
        requestedName: file.name,
        savedName: saved.saved_name,
      })
    } catch (e) {
      outcomes.push({
        kind: "refused",
        requestedName: file.name,
        reason:
          e instanceof FileDropApiError
            ? dropRefusalReason(e)
            : e instanceof Error
              ? e.message
              : "the upload failed",
      })
      if (!isPerFileDropRefusal(e)) {
        for (const unsent of files.slice(i + 1)) {
          outcomes.push({
            kind: "refused",
            requestedName: unsent.name,
            reason: NOT_SENT_SAME_REASON,
          })
        }
        break
      }
    }
  }

  const anySaved = outcomes.some((o) => o.kind === "saved")
  if (anySaved) deps.revalidateDirs([dir])
  deps.reportFinal(editorDropToast(outcomes, dir))
  if (anySaved) await deps.refreshSearchIndex()
}
