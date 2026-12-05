// Pure clipboard-paste decision; reads the `paste` event rather than
// `navigator.clipboard.read()`, which is blocked over plain HTTP.

/// A `DataTransferItem`, structurally: the real type cannot be constructed in a
/// test, so only the members this decision reads are named.
export type ClipboardItemLike = {
  readonly kind: string
  readonly type: string
  getAsFile: () => File | null
}

// Terminals carry no long-text threshold because shell pastes (commands, heredocs) go verbatim.
export type ClipboardPastePane =
  // `longTextChars` comes from `ui.upload_pasted_text_chars` (0 or absent disables
  // saving long text pastes as files).
  | { kind: "agent"; longTextChars: number }
  | { kind: "terminal" }

export type ClipboardPasteContext = {
  // True when `[server] file_drop_max_bytes > 0`.
  uploadsEnabled: boolean
  isOwner: boolean
  // Set by the verbatim-paste chord (`forcesTextPaste` in `termkeys.ts`) to bypass image and long-text uploads.
  forceText: boolean
  pane: ClipboardPastePane
}

// `ignore` (no text) and `xterm` (text for xterm) are distinct intents even though both are no-ops here.
export type ClipboardPasteAction =
  | { kind: "ignore" }
  | { kind: "xterm" }
  | {
      kind: "upload"
      files: File[]
      // Code-point count when uploading a filed long text paste; absent for images.
      pastedTextChars?: number
    }
  | {
      kind: "refused"
      /// What was turned away, so the caller can give the two refusals two toast
      /// ids; on one shared id the second silently replaces the first.
      subject: "image" | "text"
      reason: string
    }

export const NOT_OWNER_IMAGE_PASTE_REASON =
  "The image was not saved: another device is driving this session. Take over to paste it here."

export const NOT_OWNER_TEXT_PASTE_REASON =
  "The pasted text was not saved: another device is driving this session. Take over to paste it here."

// Explicit map because mime subtypes disagree with extensions (e.g. jpeg -> jpg, svg+xml -> svg).
const IMAGE_EXTENSIONS: Record<string, string> = {
  "image/png": "png",
  "image/jpeg": "jpg",
  "image/gif": "gif",
  "image/webp": "webp",
  "image/avif": "avif",
  "image/bmp": "bmp",
  "image/tiff": "tiff",
  "image/svg+xml": "svg",
}

// Used for unknown/missing mime types instead of the raw subtype, which can
// contain characters the server rejects during filename validation.
const FALLBACK_IMAGE_EXTENSION = "img"

const TEXT_PASTE_EXTENSION = "txt"

const TEXT_PASTE_MIME = "text/plain;charset=utf-8"

function two(n: number): string {
  return String(n).padStart(2, "0")
}

// Uses local time rather than UTC to match the user's clock in the folder listing.
function pastedStem(now: Date): string {
  return (
    `pasted-${now.getFullYear()}-${two(now.getMonth() + 1)}-${two(now.getDate())}` +
    `-${two(now.getHours())}${two(now.getMinutes())}${two(now.getSeconds())}`
  )
}

// Keeps any non-blank clipboard name (server suffixes collisions) or invents a timestamped one.
export function pastedImageName(
  name: string,
  type: string,
  now: Date,
): string {
  const given = name.trim()
  if (given !== "") return name
  const ext = IMAGE_EXTENSIONS[type.toLowerCase()] ?? FALLBACK_IMAGE_EXTENSION
  return `${pastedStem(now)}.${ext}`
}

export function pastedTextName(now: Date): string {
  return `${pastedStem(now)}.${TEXT_PASTE_EXTENSION}`
}

// Excludes `kind === "string"` (e.g. copied SVG markup), which stays text.
function isImageFile(item: ClipboardItemLike): boolean {
  return item.kind === "file" && item.type.toLowerCase().startsWith("image/")
}

/**
 * Decides how to handle a `paste` event; image files beat accompanying text
 * (screenshots often carry `text/html`) while non-image files are ignored.
 *
 * @param text Synchronous `text/plain` flavour (empty if absent); `DataTransferItem`
 *   string reads are async and finish too late to cancel the `paste` event.
 */
export function clipboardPasteAction(
  items: readonly ClipboardItemLike[],
  text: string,
  ctx: ClipboardPasteContext,
  now: Date,
): ClipboardPasteAction {
  const hasText = items.some((i) => i.kind === "string")
  const fallback: ClipboardPasteAction = hasText
    ? { kind: "xterm" }
    : { kind: "ignore" }
  if (!ctx.uploadsEnabled) return fallback
  // Checked before ownership so a forced text paste never reports a refusal.
  if (ctx.forceText) return fallback

  // Resolved before the ownership gate, so a clipboard carrying no usable image
  // is never reported to a watcher as a refusal.
  const files: File[] = []
  for (const item of items) {
    if (!isImageFile(item)) continue
    const file = item.getAsFile()
    if (file === null) continue
    files.push(
      new File([file], pastedImageName(file.name, file.type || item.type, now), {
        type: file.type || item.type,
      }),
    )
  }
  if (files.length > 0) {
    if (!ctx.isOwner) {
      return {
        kind: "refused",
        subject: "image",
        reason: NOT_OWNER_IMAGE_PASTE_REASON,
      }
    }
    return { kind: "upload", files }
  }

  return longTextPasteAction(text, ctx, now) ?? fallback
}

function longTextPasteAction(
  text: string,
  ctx: ClipboardPasteContext,
  now: Date,
): ClipboardPasteAction | null {
  if (ctx.pane.kind !== "agent") return null
  const limit = ctx.pane.longTextChars
  if (limit <= 0) return null
  // Capped at `limit + 1` so ordinary pastes stay O(limit) in the paste handler.
  if (countCodePoints(text, limit + 1) <= limit) return null
  if (!ctx.isOwner) {
    return {
      kind: "refused",
      subject: "text",
      reason: NOT_OWNER_TEXT_PASTE_REASON,
    }
  }
  // Full count runs only here because the toast reports the exact length.
  const chars = countCodePoints(text)
  // `Blob` encodes the string as UTF-8, so the file is the pasted string byte
  // for byte, except an unpaired surrogate, which becomes U+FFFD.
  const file = new File([text], pastedTextName(now), { type: TEXT_PASTE_MIME })
  return { kind: "upload", files: [file], pastedTextChars: chars }
}

// Counts Unicode code points (matching `pasteExceedsAttachmentLimit` in `fileDrop.ts`),
// avoiding `[...text]` per-character allocations inside the paste handler.
export function countCodePoints(
  text: string,
  cap = Number.POSITIVE_INFINITY,
): number {
  let count = 0
  for (let i = 0; i < text.length; i++) {
    if (count >= cap) return count
    const unit = text.charCodeAt(i)
    // A high surrogate followed by a low one is one code point; an unpaired high
    // surrogate counts as one on its own, which the string iterator does too.
    if (unit >= 0xd800 && unit <= 0xdbff && i + 1 < text.length) {
      const next = text.charCodeAt(i + 1)
      if (next >= 0xdc00 && next <= 0xdfff) i++
    }
    count++
  }
  return count
}
