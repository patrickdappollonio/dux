// Handles OSC 52 clipboard copies from terminal panes; when the browser refuses a write
// (expired gesture or plain HTTP), holds the text in a sticky toast for a fresh click.

import { useSyncExternalStore } from "react"

import { copyToClipboard } from "./clipboard"
import { notifyError, notifySuccess, notifyWarning } from "./notify"
import { chip, type Prose, prose } from "./prose"

export const COPY_PREVIEW_CHARS = 60

/** Flattens whitespace and truncates `text` to `COPY_PREVIEW_CHARS` code points with an ellipsis. */
export function copyPreview(text: string): string {
  const flat = Array.from(text.replace(/\s+/g, " ").trim())
  if (flat.length <= COPY_PREVIEW_CHARS) return flat.join("")
  return `${flat.slice(0, COPY_PREVIEW_CHARS).join("")}…`
}

/** Writes `text` to the clipboard without stealing focus from an active terminal or draft. */
export function copyKeepingFocus(text: string): Promise<boolean> {
  return copyToClipboard(text, { keepFocus: true })
}

/// The toast id for a pane's blocked copies: a newer one from the same pane
/// replaces the older, since the program's clipboard only ever holds the last.
export function blockedCopyToastId(paneTag: string): string {
  return `dux-copy-blocked-${paneTag}`
}

function blockedMessage(source: string, text: string): Prose {
  const preview = copyPreview(text)
  return preview
    ? prose`${chip(source)} tried to copy ${chip(preview)} to your clipboard, but the browser blocked it. Press Copy to copy it now.`
    : prose`${chip(source)} tried to copy some blank text to your clipboard, but the browser blocked it. Press Copy to copy it now.`
}

function refusedMessage(source: string): Prose {
  return prose`Your browser refused to copy the text from ${chip(source)}, even from a button press. Press Show text to select it and copy it yourself.`
}

/** Raises a sticky warning toast holding `text` in its Copy action closure until
 *  a retry succeeds or the user dismisses it. */
export function reportBlockedCopy(paneTag: string, source: string, text: string): void {
  const id = blockedCopyToastId(paneTag)
  const generation = (blockedGenerations.get(paneTag) ?? 0) + 1
  blockedGenerations.set(paneTag, generation)
  // Sticky: the program already considers the text copied, so auto-dismissing would lose it.
  notifyWarning(blockedMessage(source, text), {
    id,
    sticky: true,
    action: {
      label: "Copy",
      onClick: () => void retryBlockedCopy(paneTag, generation, source, text),
    },
  })
}

// Per-pane generation counter so a slow retry from an older blocked copy
// does not overwrite a newer blocked-copy toast for the same pane.
const blockedGenerations = new Map<string, number>()

async function retryBlockedCopy(
  paneTag: string,
  generation: number,
  source: string,
  text: string,
): Promise<void> {
  const id = blockedCopyToastId(paneTag)
  const copied = await copyKeepingFocus(text)
  if (blockedGenerations.get(paneTag) !== generation) return
  if (copied) {
    notifySuccess(prose`Copied the text from ${chip(source)} to your clipboard.`, { id })
    return
  }
  // Sticky for the same reason as the toast it replaces.
  notifyError(refusedMessage(source), {
    id,
    sticky: true,
    action: { label: "Show text", onClick: () => showCopyText({ source, text }), opensDialog: true },
  })
}

export interface CopyTextView {
  source: string
  text: string
}

let shown: CopyTextView | null = null
const listeners = new Set<() => void>()

function publish(next: CopyTextView | null): void {
  shown = next
  for (const l of [...listeners]) l()
}

export function showCopyText(view: CopyTextView): void {
  publish(view)
}

export function closeCopyText(): void {
  publish(null)
}

function subscribe(l: () => void): () => void {
  listeners.add(l)
  return () => listeners.delete(l)
}

export function shownCopyText(): CopyTextView | null {
  return shown
}

export function useCopyText(): CopyTextView | null {
  return useSyncExternalStore(subscribe, shownCopyText, shownCopyText)
}
