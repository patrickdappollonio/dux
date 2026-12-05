// Notifications here carry no toast id: sonner restarts a shared id's close
// timer on each re-raise, so repeated drags would pin the toast open.

import { copyToClipboard } from "./clipboard"
import { notifyError, notifySuccess } from "./notify"

interface Selectable {
  getSelection(): string
}

interface Pasteable {
  paste(text: string): void
}

// Must be called from a user gesture so the plain-HTTP execCommand fallback
// works; calls `refocus` once the copy settles.
export async function copyTermSelection(
  term: Selectable,
  refocus: () => void,
): Promise<void> {
  const sel = term.getSelection()
  if (!sel) return
  try {
    const ok = await copyToClipboard(sel)
    if (ok) notifySuccess("Copied to clipboard")
    else notifyError("Couldn't copy to clipboard")
  } finally {
    refocus()
  }
}

export async function pasteIntoTerm(
  term: Pasteable,
  refocus: () => void,
): Promise<void> {
  await pasteClipboardText((text) => term.paste(text), refocus)
}

// Guards `readText` for plain-HTTP origins and Firefox web content where the
// API is absent, and hands the text to `deliver` (the active typing surface).
export async function pasteClipboardText(
  deliver: (text: string) => void,
  refocus: () => void,
): Promise<void> {
  const read = navigator.clipboard?.readText?.()
  if (!read) {
    notifyError("Couldn't read clipboard, use Ctrl+v to paste")
    refocus()
    return
  }
  try {
    deliver(await read)
  } catch {
    notifyError("Couldn't read clipboard, use Ctrl+v to paste")
  } finally {
    refocus()
  }
}
