// Handles file drops, clipboard image/long-text pastes, and picker attachments.
// Files are uploaded to disk and their paths pasted over the browser's own gated socket.
import { useEffect, useRef } from "react"
import type { Terminal } from "@xterm/xterm"

import { clipboardPasteAction } from "@/lib/clipboardPaste"
import {
  type DropContext,
  type DropOutcome,
  dragCarriesFiles,
  dropToastFor,
  dragDropPasteFor,
  dropRefusalReason,
  nextFileDropToastId,
  pasteExceedsAttachmentLimit,
  pastePayload,
  preDropRefusal,
  tooLongToAttachReason,
  NOT_SENT_SAME_REASON,
} from "@/lib/fileDrop"
import { FileDropApiError, stopsDropBatch, uploadDroppedFile } from "@/lib/fileDropApi"
import { rowBlockFor } from "@/lib/paneCover"
import {
  TAKEOVER_WAIT_MS,
  takeoverInFlight,
  useTakeoverInFlight,
} from "@/lib/takeoverFlight"
import { notify, notifyBusy, notifyError } from "@/lib/notify"
import { chip, prose } from "@/lib/prose"
import { registerAttachCapability } from "@/lib/attachRegistry"
import type { PtySocket } from "@/lib/ptySocket"

import type { LiveSettings } from "./liveValues"
import type { ConnectionIdentity, OwnershipVerdict } from "./channels"

export type UploadSink = {
  delivery: "sent" | "draft"
  // Checked right before each file's delivery: ownership or socket state can
  // change between files in a batch. Returns the refusal reason, or null.
  unavailable: () => string | null
  deliver: (payload: string) => void
}

export type UploadPipelineDeps = {
  id: string
  row: string
  kind: "agent" | "terminal"
  live: LiveSettings
  ownership: OwnershipVerdict
  connId: ConnectionIdentity
  termRef: { current: Terminal | null }
  ptyRef: { current: PtySocket | null }
  composeInputRef: { current: HTMLTextAreaElement | null }
  insertComposeText: (text: string) => void
  // Must run synchronously from the activating click or the browser drops user
  // activation and blocks the file dialog.
  openFilePicker: () => Promise<File[]>
  isOwner: boolean
  phoneDevice: boolean
  fileDropEnabled: boolean
  rowSubject: "agent" | "terminal"
  rowDriver: () => string | null
  /** Runs right before a path is pasted into the terminal. */
  beforeTerminalPaste?: () => void
}

export type UploadPipeline = {
  runUpload: (
    files: File[],
    sink: UploadSink,
    pastedTextChars?: number,
  ) => Promise<void>
  activeUploadSink: () => UploadSink
  attachFromPicker: () => void
  armForcedTextPaste: () => void
  onClipboardPaste: (e: ClipboardEvent) => void
  paneAcceptsFileDrag: (e: React.DragEvent) => boolean
}

export function useUploadPipeline(deps: UploadPipelineDeps): UploadPipeline {
  const {
    id,
    row,
    kind,
    live,
    ownership,
    connId,
    termRef,
    ptyRef,
    composeInputRef,
    insertComposeText,
    openFilePicker,
    isOwner,
    phoneDevice,
    fileDropEnabled,
    rowSubject,
    rowDriver,
    beforeTerminalPaste,
  } = deps
  const forcedTextPasteRef = useRef(false)
  const goneRef = useRef<AbortController | null>(null)
  useEffect(() => {
    const gone = new AbortController()
    goneRef.current = gone
    return () => gone.abort()
  }, [])
  const flying = useTakeoverInFlight(row)
  // True while this page's take-over is in flight or has not yet reached this pane.
  const takingOverNow = () => takeoverInFlight(row) || !ownership.read()

  function terminalUploadSink(): UploadSink {
    return {
      delivery: "sent",
      unavailable: () => {
        if (!ownership.read()) return "another device took over input"
        // Writes to a closed socket drop silently, so check before delivering.
        if (!termRef.current || !(ptyRef.current?.isOpen ?? false)) {
          return "the connection dropped"
        }
        return null
      },
      // Routed through xterm so bracketed paste (DECSET 2004) applies only when enabled.
      deliver: (payload) => {
        beforeTerminalPaste?.()
        termRef.current?.paste(payload)
      },
    }
  }

  function composeUploadSink(): UploadSink {
    return {
      delivery: "draft",
      // Unlike terminalUploadSink, no socket check (Send gates wire writes) and no
      // fallback to the terminal if the compose bar closes mid-batch.
      unavailable: () => {
        if (!ownership.read()) return "another device took over input"
        if (!live.current.composeActive || composeInputRef.current === null) {
          return "the message box closed"
        }
        return null
      },
      deliver: insertComposeText,
    }
  }

  function activeUploadSink(): UploadSink {
    return live.current.composeActive && composeInputRef.current !== null
      ? composeUploadSink()
      : terminalUploadSink()
  }

  // Sequential on purpose: uploads and pasted paths stay in dropped order.
  // Path format and limits are re-read per file in case config or provider changes mid-batch.
  async function handleUploadedFiles(
    files: File[],
    toastId: string,
    sink: UploadSink,
    takingOver: boolean,
    pastedTextChars?: number,
  ) {
    if (files.length === 0) return
    const outcomes: DropOutcome[] = []
    const drivenElsewhere =
      !ownership.read() && !takeoverInFlight(row) && rowBlockFor(row) === "other"
    // Wait once for this pane to learn it drives the row after a take-over.
    const heard =
      takingOver && !drivenElsewhere
        ? untilOwner(ownership, (goneRef.current ??= new AbortController()).signal)
        : null

    for (const [i, file] of files.entries()) {
      if (drivenElsewhere) {
        outcomes.push({
          kind: "refused",
          requestedName: file.name,
          reason:
            i > 0
              ? NOT_SENT_SAME_REASON
              : `this ${rowSubject} is active on ${rowDriver() ?? "another device"}, so it was not uploaded. Take over the ${rowSubject} on this device, then try again`,
        })
        continue
      }
      const maxBytes =
        live.current.fileDropMaxBytes ?? (live.current.fileDropEnabled ? undefined : 0)
      const preRefusal = preDropRefusal(file, maxBytes)
      if (preRefusal !== null) {
        outcomes.push({
          kind: "refused",
          requestedName: file.name,
          reason: preRefusal,
        })
        continue
      }
      notifyBusy(
        files.length === 1
          ? prose`Uploading ${chip(file.name)}...`
          : prose`Uploading ${chip(file.name)} (${i + 1} of ${files.length})...`,
        { id: toastId, origin: "local" },
      )
      let saved
      try {
        saved = await uploadDroppedFile(file, {
          pty: id,
          row,
          // Terminal socket id, not the events-socket id used by other API modules.
          conn: () => connId.read(),
        })
      } catch (e) {
        outcomes.push({
          kind: "refused",
          requestedName: file.name,
          reason:
            e instanceof FileDropApiError
              ? dropRefusalReason(e)
              : "the upload failed",
        })
        if (stopsDropBatch(e)) {
          for (const unsent of files.slice(i + 1)) {
            outcomes.push({
              kind: "refused",
              requestedName: unsent.name,
              reason: NOT_SENT_SAME_REASON,
            })
          }
          break
        }
        continue
      }
      // Captured per file: a terminal can cd between sequential uploads.
      const where = {
        requestedName: saved.requested_name,
        savedName: saved.saved_name,
        path: saved.path,
        folderLabel: saved.folder_label,
      }

      if (heard !== null) await heard
      const unavailable =
        heard !== null && !ownership.read() && rowBlockFor(row) !== "other"
          ? "this device's take-over had not reached this pane yet"
          : sink.unavailable()
      if (unavailable !== null) {
        outcomes.push({
          kind: "saved-not-sent",
          ...where,
          reason: unavailable,
        })
        continue
      }

      const { form, charLimit } = dragDropPasteFor(
        live.current.configuredDropPaste,
        kind === "agent"
          ? {
              kind: "agent",
              launched: live.current.launchedDropPaste,
              provider: live.current.providerName,
            }
          : { kind: "terminal" },
      )
      const payload = pastePayload(where.path, form)
      // Over the CLI's limit, pasting would be treated as raw text rather than a path.
      if (charLimit !== null && pasteExceedsAttachmentLimit(payload, charLimit)) {
        outcomes.push({
          kind: "saved-not-sent",
          ...where,
          reason: tooLongToAttachReason(charLimit),
        })
        continue
      }

      sink.deliver(payload)
      outcomes.push({ kind: "sent", ...where })
    }

    const ctx: DropContext = {
      kind,
      delivery: sink.delivery,
      pastedTextChars,
    }
    const report = dropToastFor(outcomes, ctx)
    notify(report.tone, report.prose, { id: toastId, sticky: report.sticky })
  }

  // One toast id per batch keeps concurrent drops' spinners and reports separate.
  async function runUpload(
    files: File[],
    sink: UploadSink,
    pastedTextChars?: number,
    takingOver = takingOverNow(),
  ) {
    const toastId = nextFileDropToastId()
    try {
      await handleUploadedFiles(files, toastId, sink, takingOver, pastedTextChars)
    } catch (e) {
      notifyError(
        `The upload failed unexpectedly: ${e instanceof Error ? e.message : String(e)}`,
        { id: toastId },
      )
    }
  }

  function attachFromPicker(): void {
    // Read takingOver at the click, but resolve the sink after the picker settles.
    const takingOver = takingOverNow()
    void openFilePicker().then((files) => {
      if (files.length === 0) return
      void runUpload(files, activeUploadSink(), undefined, takingOver)
    })
  }

  useEffect(() => {
    if (!((isOwner || flying) && fileDropEnabled)) return
    return registerAttachCapability(id, attachFromPicker)
    // attachFromPicker reads refs and props directly; listing it would re-register every render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [id, isOwner, flying, fileDropEnabled])

  // Keydown has no clipboard data and paste has no modifiers, so Ctrl/Cmd+Shift+V
  // arms a one-shot latch that expires on the next task if no paste fires.
  function armForcedTextPaste() {
    forcedTextPasteRef.current = true
    setTimeout(() => {
      forcedTextPasteRef.current = false
    }, 0)
  }

  // Capture-phase paste listener (not navigator.clipboard.read, blocked on plain HTTP)
  // so dux handles image and long-text pastes before xterm's textarea listener.
  function onClipboardPaste(e: ClipboardEvent) {
    const forceText = forcedTextPasteRef.current
    forcedTextPasteRef.current = false
    const items = Array.from(e.clipboardData?.items ?? [])
    const action = clipboardPasteAction(
      items,
      // Read synchronously while the event is still cancellable; DataTransferItem.getAsString
      // is async and resolves only after xterm has already pasted.
      e.clipboardData?.getData("text/plain") ?? "",
      {
        uploadsEnabled: live.current.fileDropEnabled,
        isOwner: ownership.read() || takeoverInFlight(row),
        forceText,
        pane:
          kind === "agent"
            ? { kind: "agent", longTextChars: live.current.pastedTextChars }
            : { kind: "terminal" },
      },
      new Date(),
    )
    if (action.kind === "upload") {
      e.preventDefault()
      e.stopPropagation()
      void runUpload(action.files, activeUploadSink(), action.pastedTextChars)
      return
    }
    if (action.kind === "refused") {
      e.preventDefault()
      e.stopPropagation()
      notifyError(action.reason, {
        // Separate ids so image and text refusals do not overwrite each other.
        id:
          action.subject === "text"
            ? "clipboard-text-paste"
            : "clipboard-image-paste",
      })
      return
    }
  }

  function paneAcceptsFileDrag(e: React.DragEvent): boolean {
    return (
      fileDropEnabled &&
      (isOwner || takeoverInFlight(row)) &&
      !phoneDevice &&
      dragCarriesFiles(e.dataTransfer.types)
    )
  }

  return {
    runUpload,
    activeUploadSink,
    attachFromPicker,
    armForcedTextPaste,
    onClipboardPaste,
    paneAcceptsFileDrag,
  }
}

// Polls ownership until the take-over wait deadline or abort; OwnershipVerdict has no subscription.
function untilOwner(ownership: OwnershipVerdict, gone: AbortSignal): Promise<void> {
  const deadline = Date.now() + TAKEOVER_WAIT_MS
  return new Promise((resolve) => {
    let timer: ReturnType<typeof setTimeout> | undefined
    const stop = () => {
      clearTimeout(timer)
      gone.removeEventListener("abort", stop)
      resolve()
    }
    const check = () => {
      if (ownership.read() || Date.now() >= deadline || gone.aborted) stop()
      else timer = setTimeout(check, 50)
    }
    gone.addEventListener("abort", stop)
    check()
  })
}
