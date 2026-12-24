// Pure status-bar planning and formatting; inapplicable items are omitted rather than blank.

// The slice of Monaco's code editor the bar reads. Structural, so this module
// never imports the Monaco bundle and the tests can hand it a stand-in.
export interface EditorStatusSource {
  getModel(): {
    getLineCount(): number
    getEOL(): string
    getOptions(): { insertSpaces: boolean; tabSize: number; indentSize: number }
    getValueLengthInRange(range: never): number
  } | null
  getPosition(): { lineNumber: number; column: number } | null
  getSelection(): { isEmpty(): boolean } | null
}

export interface Indentation {
  kind: "spaces" | "tabs"
  size: number
}

export interface EditorCursorStatus {
  line: number
  column: number
  // Characters the selection covers, 0 when there is none.
  selected: number
  lineCount: number
  indentation: Indentation
  eol: "LF" | "CRLF"
}

// Indentation is read from the model (after Monaco's per-file detection), not dux's defaults.
export function readEditorStatus(
  editor: EditorStatusSource,
): EditorCursorStatus | null {
  const model = editor.getModel()
  if (model === null) return null
  const position = editor.getPosition()
  const selection = editor.getSelection()
  const options = model.getOptions()
  return {
    line: position?.lineNumber ?? 1,
    column: position?.column ?? 1,
    selected:
      selection === null || selection.isEmpty()
        ? 0
        : model.getValueLengthInRange(selection as never),
    lineCount: model.getLineCount(),
    indentation: options.insertSpaces
      ? { kind: "spaces", size: options.indentSize }
      : { kind: "tabs", size: options.tabSize },
    eol: eolLabel(model.getEOL()),
  }
}

export function cursorLabel(status: EditorCursorStatus): string {
  const at = `Ln ${status.line}, Col ${status.column}`
  return status.selected > 0 ? `${at} (${status.selected} selected)` : at
}

export function lineCountLabel(count: number): string {
  return `${count.toLocaleString("en-US")} ${count === 1 ? "line" : "lines"}`
}

export function indentationLabel(indentation: Indentation): string {
  return `${indentation.kind === "spaces" ? "Spaces" : "Tabs"}: ${indentation.size}`
}

export function eolLabel(eol: string): "LF" | "CRLF" {
  return eol === "\r\n" ? "CRLF" : "LF"
}

const UNITS = ["KiB", "MiB", "GiB", "TiB"] as const

// Compact on purpose: the file info panel spells out the exact byte count, and a
// status bar item has room for one short figure.
export function formatFileSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  let value = bytes / 1024
  let unit: string = UNITS[0]
  for (let i = 1; i < UNITS.length && value >= 1024; i += 1) {
    value /= 1024
    unit = UNITS[i]
  }
  return `${value.toFixed(1)} ${unit}`
}

export interface ImageDimensions {
  path: string
  width: number
  height: number
}

// What the browser has reported about a video or audio file, tagged with its path
// like `ImageDimensions`; a value it has not reported yet is null.
export interface MediaFacts {
  path: string
  duration: number | null
  width: number | null
  height: number | null
}

export interface StatusBarInput {
  tab: { path: string; mode: "file" | "diff" } | null
  dirty: boolean
  readOnly: boolean
  image: boolean
  // Tagged with path so a loading image never borrows the previous image's dimensions.
  imageDims: ImageDimensions | null
  // A video or audio file, shown in the player.
  media: boolean
  mediaFacts: MediaFacts | null
  fileReady: boolean
  binary: boolean
  preview: boolean
  // True only for a live two-sided diff editor (not a patch head, binary refusal, or preview).
  diffEditorShown: boolean
  // The size on disk from the last read or save, null when none is known.
  size: number | null
  // The language registry has loaded, so the picker has rows to offer.
  languageAvailable: boolean
  // File encoding label (plain UTF-8 included), or null before the first read.
  encodingLabel: string | null
  // The file's line endings are mixed or include a lone CR.
  mixedEol: boolean
  // Line ending style a save writes (null if unread); Monaco's model is always LF.
  eol: "LF" | "CRLF" | null
  // Encoding label of a large-file diff patch head while shown, else null.
  diffHeadEncodingLabel: string | null
  // Non-default read-only reason (e.g. unwritable encoding), or null.
  readOnlyReason: string | null
}

export interface StatusBarPlan {
  path: string | null
  dirty: boolean
  readOnly: boolean
  size: number | null
  dimensions: { width: number; height: number } | null
  // A video's or a song's length in seconds, once known.
  duration: number | null
  // True while Monaco's code editor is on screen (enables cursor, lines, indent, EOL).
  editing: boolean
  language: boolean
  // Encoding label for a text file or a large-file diff patch head; null for images, binaries, and two-sided diffs.
  encoding: string | null
  // Show "Mixed" in place of the save line-ending style.
  mixedEol: boolean
  // Save line-ending style, or null to fall back to Monaco's report (older servers).
  eol: "LF" | "CRLF" | null
  readOnlyReason: string | null
}

const EMPTY_PLAN: StatusBarPlan = {
  path: null,
  dirty: false,
  readOnly: false,
  size: null,
  dimensions: null,
  duration: null,
  editing: false,
  language: false,
  encoding: null,
  mixedEol: false,
  eol: null,
  readOnlyReason: null,
}

export function planStatusBar(input: StatusBarInput): StatusBarPlan {
  const { tab } = input
  if (tab === null) return EMPTY_PLAN
  if (input.image) {
    const dims =
      input.imageDims !== null && input.imageDims.path === tab.path
        ? { width: input.imageDims.width, height: input.imageDims.height }
        : null
    return { ...EMPTY_PLAN, path: tab.path, dimensions: dims }
  }
  if (input.media) {
    const facts = input.mediaFacts?.path === tab.path ? input.mediaFacts : null
    const { width, height, duration } = facts ?? { width: null, height: null, duration: null }
    return {
      ...EMPTY_PLAN,
      path: tab.path,
      dimensions: width !== null && height !== null && width > 0 && height > 0 ? { width, height } : null,
      duration: duration !== null && Number.isFinite(duration) ? duration : null,
    }
  }
  if (tab.mode === "diff") {
    // Diffs show two versions so single-file size/cursor omit; the language picker still highlights the diff.
    return {
      ...EMPTY_PLAN,
      path: tab.path,
      dirty: input.dirty,
      language: input.diffEditorShown && input.languageAvailable,
      // Two-sided diffs decode each side independently; only a patch head has one encoding.
      encoding: input.diffHeadEncodingLabel,
    }
  }
  const editing = input.fileReady && !input.binary && !input.preview
  return {
    ...EMPTY_PLAN,
    path: tab.path,
    dirty: input.dirty,
    readOnly: input.readOnly,
    size: input.fileReady ? input.size : null,
    editing,
    language: editing && input.languageAvailable,
    // Kept during preview: the preview decodes the same text and saves in this encoding.
    encoding: input.fileReady && !input.binary ? input.encodingLabel : null,
    mixedEol: editing && input.mixedEol,
    eol: editing ? input.eol : null,
    readOnlyReason: input.readOnly ? input.readOnlyReason : null,
  }
}
