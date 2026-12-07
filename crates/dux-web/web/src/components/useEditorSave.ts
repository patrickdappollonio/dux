import { useState } from "react"
import type { Dispatch, RefObject, SetStateAction } from "react"
import {
  FileConflictError,
  FileUnmappableError,
  fileApi,
} from "@/lib/fileApi"
import { errorNotice } from "@/lib/jsonRequest"
import {
  answerApplies,
  baselineSavedBuffer,
  bufferReadEncoding,
  changeSignalFor,
  diskFactKey,
  isBufferDirty,
  isBufferStale,
  textForSave,
} from "@/lib/editorBuffers"
import type {
  ChangesSliceView,
  DiskState,
  TabBuffer,
} from "@/lib/editorBuffers"
import { rootKey, type EditorRoot } from "@/lib/editorRoot"
import {
  acquireLane,
  LaneDeadlineError,
  laneBusy,
  laneKey,
  laneOpWords,
  withLaneDeadline,
} from "@/lib/editorLane"
import {
  encodingLabel,
  unmappableNotice,
  type SaveEncoding,
} from "@/lib/editorEncoding"
import { chip, prose } from "@/lib/prose"
import { saveResolutionOutcome } from "@/lib/editorTabs"
import {
  notifyError,
  notifyInfo,
  notifySuccess,
  notifyWarning,
} from "@/lib/notify"
import { editorSetTabDirty } from "@/lib/store"
import type { SaveConflictTarget } from "@/components/SaveConflictDialog"

interface OpenTabRef {
  id: string
}

interface UseEditorSaveOptions {
  root: EditorRoot
  tabsRef: RefObject<readonly OpenTabRef[]>
  sliceRef: RefObject<ChangesSliceView | null>
  buffersRef: RefObject<Map<string, TabBuffer>>
  // False once the editor component that owns these buffers has unmounted.
  aliveRef: RefObject<boolean>
  // Passed via ref because the file-reads hook is initialized after useEditorSave.
  rereadRef: RefObject<((tabId: string, path: string) => void) | null>
  setBuffers: Dispatch<SetStateAction<Map<string, TabBuffer>>>
  raiseDiskBanner: (
    tabId: string,
    path: string,
    state: DiskState,
    fact: string,
  ) => void
}

export function useEditorSave({
  root,
  tabsRef,
  sliceRef,
  buffersRef,
  aliveRef,
  rereadRef,
  setBuffers,
  raiseDiskBanner,
}: UseEditorSaveOptions) {
  const [savingTabId, setSavingTabId] = useState<string | null>(null)
  const [savingPaths, setSavingPaths] = useState<Set<string>>(() => new Set())
  const [saveConflict, setSaveConflict] =
    useState<SaveConflictTarget | null>(null)

  function writeBuffer(
    tabId: string,
    path: string,
    body: string,
    encoding: SaveEncoding,
    expected?: { modified: string | null; size: number | null },
    converting = false,
  ): void {
    const lane = laneKey(rootKey(root), path)
    const release = acquireLane(lane, converting ? "convert" : "save")
    if (release === null) {
      const busy = laneBusy(lane)
      notifyInfo(
        prose`${chip(path)} is busy with ${busy ? laneOpWords(busy) : "another operation"}; nothing was saved. Try again when it finishes.`,
      )
      return
    }
    const from = buffersRef.current.get(tabId)
    const ticket = { path, generation: from?.generation ?? 0 }
    const readAs =
      from && !isBufferStale(from, path) ? bufferReadEncoding(from) : undefined
    const applies = () =>
      answerApplies(ticket, aliveRef.current, buffersRef.current.get(tabId))
    // Defers a post-save reread until finally() releases the file lane.
    let reread = false
    setSavingTabId(tabId)
    setSavingPaths((prev) => {
      const next = new Set(prev)
      next.add(path)
      return next
    })
    withLaneDeadline(
      fileApi.write(
        root,
        path,
        // The editor holds its text with LF breaks; the file gets its own style.
        textForSave(from && !isBufferStale(from, path) ? from : undefined, body),
        expected,
        encoding,
        readAs,
      ),
      converting ? "convert" : "save",
    )
      .then((result) => {
        const tabStillOpen = tabsRef.current.some((tab) => tab.id === tabId)
        const outcome = saveResolutionOutcome(path, tabStillOpen)
        if (applies()) {
          const now = buffersRef.current.get(tabId)!
          setBuffers((prev) => {
            const current = prev.get(tabId)
            if (!current || !answerApplies(ticket, true, current)) return prev
            const next = new Map(prev)
            next.set(
              tabId,
              baselineSavedBuffer(
                current,
                body,
                { modified: result.modified, size: result.size },
                changeSignalFor(sliceRef.current, path),
                encoding,
                result,
              ),
            )
            return next
          })
          // Recompute dirty against the saved body so edits typed in flight stay marked unsaved.
          editorSetTabDirty(
            root,
            tabId,
            isBufferDirty(
              baselineSavedBuffer(
                now,
                body,
                { modified: result.modified, size: result.size },
                "",
                encoding,
                result,
              ),
            ),
          )
        } else if (aliveRef.current && tabStillOpen) {
          const now = buffersRef.current.get(tabId)
          reread = now !== undefined && !isBufferStale(now, path)
        }
        if (outcome.tone === "warning") notifyWarning(outcome.message)
        else if (converting)
          notifySuccess(
            prose`Saved ${chip(path)} as ${encodingLabel(encoding.encoding, encoding.bom)}.`,
          )
        else notifySuccess(outcome.message)
      })
      .catch((error) => {
        if (error instanceof FileConflictError) {
          // The tab moved to another reading: the old save's answer is about a
          // file nobody is looking at, so there is no overwrite to offer.
          if (!applies()) {
            notifyError(
              error.deleted
                ? prose`The file ${chip(path)} was deleted on disk after you opened it, so nothing was written.`
                : prose`The file ${chip(path)} changed on disk after you opened it, so nothing was written.`,
            )
            return
          }
          raiseDiskBanner(
            tabId,
            path,
            error.deleted ? "deleted" : "changed",
            diskFactKey(
              error.deleted
                ? null
                : { modified: error.modified, size: error.size },
            ),
          )
          setSaveConflict({
            tabId,
            path,
            body,
            encoding,
            deleted: error.deleted,
          })
          return
        }
        if (error instanceof LaneDeadlineError) {
          // Sticky: the write timed out with unknown disk state, so the user must check.
          notifyError(prose`Saving ${chip(path)}: ${error.message}.`, { sticky: true })
          return
        }
        if (error instanceof FileUnmappableError) {
          notifyError(unmappableNotice(path, error))
          return
        }
        notifyError(errorNotice(error, "could not save file"))
      })
      .finally(() => {
        release()
        setSavingTabId((id) => (id === tabId ? null : id))
        setSavingPaths((prev) => {
          if (!prev.has(path)) return prev
          const next = new Set(prev)
          next.delete(path)
          return next
        })
        if (reread && aliveRef.current) rereadRef.current?.(tabId, path)
      })
  }

  return {
    savingTabId,
    savingPaths,
    saveConflict,
    setSaveConflict,
    writeBuffer,
  }
}
