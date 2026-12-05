// Copies text via Clipboard API, a copy-event fallback (avoids focus shifts and
// terminal focus reports over HTTP), or a hidden textarea; returns false if refused.
export async function copyToClipboard(
  text: string,
  { keepFocus = false }: { keepFocus?: boolean } = {},
): Promise<boolean> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text)
      return true
    }
  } catch {
    // Permission denied / not focused / insecure context: try the legacy path.
  }
  const viaEvent = copyEventCopy(text)
  if (viaEvent !== null) return viaEvent
  if (composing) return false
  if (!keepFocus) return legacyCopy(text)
  const prior = document.activeElement as
    | (Focusable & { isConnected?: boolean })
    | null
  try {
    return legacyCopy(text)
  } finally {
    if (
      prior &&
      typeof prior.focus === "function" &&
      prior.isConnected !== false &&
      document.activeElement !== (prior as unknown)
    ) {
      prior.focus({ preventScroll: true })
    }
  }
}

/// Focus is the one thing a caller can read and set; structural so a test needs
/// no DOM.
interface Focusable {
  focus(options?: FocusOptions): void
}

// Returns true/false if the copy event handled it, or null when the caller
// should fall back to the hidden-textarea path.
function copyEventCopy(text: string): boolean | null {
  if (
    typeof document === "undefined" ||
    typeof document.addEventListener !== "function" ||
    typeof document.execCommand !== "function"
  ) {
    return null
  }
  let fired = false
  let written = false
  const onCopy = (ev: Event) => {
    fired = true
    const data = (ev as ClipboardEvent).clipboardData
    if (!data) return
    data.setData("text/plain", text)
    ev.preventDefault()
    // Capture on the document runs before xterm's or Monaco's own copy handler,
    // which would otherwise overwrite the data with their selection.
    ev.stopImmediatePropagation()
    written = true
  }
  document.addEventListener("copy", onCopy, true)
  let ok: boolean
  try {
    ok = document.execCommand("copy")
  } catch {
    ok = false
  } finally {
    document.removeEventListener("copy", onCopy, true)
  }
  if (written) return ok
  if (fired) return null
  // Without user activation the browser refused the copy; otherwise it simply
  // fires no copy event without a selection (e.g. Safari), so try the textarea.
  const activation =
    typeof navigator === "undefined"
      ? undefined
      : (navigator as Navigator & { userActivation?: { isActive: boolean } }).userActivation
  return activation && !activation.isActive ? false : null
}

let composing = false

/// Track IME compositions anywhere under `target` (the document, in the app), so
/// a copy never takes focus in the middle of one. Returns the undo.
export function watchComposition(target: EventTarget): () => void {
  const start = () => {
    composing = true
  }
  const end = () => {
    composing = false
  }
  target.addEventListener("compositionstart", start, true)
  target.addEventListener("compositionend", end, true)
  return () => {
    target.removeEventListener("compositionstart", start, true)
    target.removeEventListener("compositionend", end, true)
    composing = false
  }
}

function legacyCopy(text: string): boolean {
  try {
    const ta = document.createElement("textarea")
    ta.value = text
    ta.style.position = "fixed"
    ta.style.top = "0"
    ta.style.left = "0"
    ta.style.opacity = "0"
    document.body.appendChild(ta)
    try {
      ta.focus()
      ta.select()
      return document.execCommand("copy")
    } finally {
      document.body.removeChild(ta)
    }
  } catch {
    return false
  }
}
