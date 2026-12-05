// Pure parser and builder for hash query tails (pane theater and editor view).
// Kept free of the store so the store can read it at module init.

import { REOPEN_CHOICES } from "./editorEncoding"
import { isImagePreviewPath, previewKind } from "./editorPreview"

// Editor view state encoded in the URL query; `line` (cursor) and `top`
// (first visible line) are 1-based line numbers.
export interface EditorViewState {
  preview: boolean
  line: number | null
  top: number | null
  language: string | null
  encoding: string | null
}

export const DEFAULT_EDITOR_VIEW: EditorViewState = {
  preview: false,
  line: null,
  top: null,
  language: null,
  encoding: null,
}

// Only known keys form a query tail; anything else after `?` stays part of
// a literal hand-written path (e.g. `a?b.md` or `a?b=c.md`).
const QUERY_PART = /^(?:view|line|top|lang|enc)=[^&]*$/

/** Splits a query tail off a raw hash before decoding, keeping the first
 * raw value per key so one malformed escape only drops that field. */
export function splitRouteQuery(raw: string): {
  hash: string
  params: Map<string, string>
} {
  const at = raw.indexOf("?")
  const params = new Map<string, string>()
  if (at < 0) return { hash: raw, params }
  const parts = raw.slice(at + 1).split("&")
  if (!parts.every((part) => QUERY_PART.test(part))) return { hash: raw, params }
  for (const part of parts) {
    const eq = part.indexOf("=")
    const key = part.slice(0, eq)
    if (!params.has(key)) params.set(key, part.slice(eq + 1))
  }
  return { hash: raw.slice(0, at), params }
}

export function queryTheater(params: ReadonlyMap<string, string>): boolean {
  return params.get("view") === "theater"
}

function decoded(params: ReadonlyMap<string, string>, key: string): string | null {
  const raw = params.get(key)
  if (raw === undefined) return null
  try {
    return decodeURIComponent(raw)
  } catch {
    return null
  }
}

function lineNumber(value: string | null): number | null {
  return value !== null && /^[1-9][0-9]{0,8}$/.test(value) ? Number(value) : null
}

// The shape of a Monaco language id. Whether Monaco actually has the language
// is only known once its registry has loaded, so that check is the editor's.
const LANGUAGE_ID = /^[A-Za-z0-9._+#-]{1,64}$/

function languageId(value: string | null): string | null {
  return value !== null && LANGUAGE_ID.test(value) ? value : null
}

function encodingName(value: string | null): string | null {
  return value !== null && REOPEN_CHOICES.some((c) => c.encoding === value)
    ? value
    : null
}

/** Parses editor view query params for `path` in `mode` into canonical form. */
export function editorViewFromQuery(
  params: ReadonlyMap<string, string>,
  mode: "file" | "diff",
  path: string | null,
): EditorViewState | undefined {
  return canonicalEditorView(mode, path, {
    preview: params.get("view") === "preview",
    line: lineNumber(decoded(params, "line")),
    top: lineNumber(decoded(params, "top")),
    language: languageId(decoded(params, "lang")),
    encoding: encodingName(decoded(params, "enc")),
  })
}

/** Drops fields invalid for `mode`/`path` and returns `undefined` when
 * all fields are default, so `parse(write(view)) == view` holds. */
export function canonicalEditorView(
  mode: "file" | "diff",
  path: string | null,
  view: EditorViewState | undefined,
): EditorViewState | undefined {
  if (view === undefined || path === null || isImagePreviewPath(path)) return undefined
  const fileMode = mode === "file"
  const next: EditorViewState = {
    preview: view.preview && previewKind(path) !== null,
    line: fileMode ? view.line : null,
    top: fileMode ? view.top : null,
    language: view.language,
    encoding: view.encoding,
  }
  return sameEditorView(next, DEFAULT_EDITOR_VIEW) ? undefined : next
}

export function sameEditorView(
  a: EditorViewState | undefined,
  b: EditorViewState | undefined,
): boolean {
  const x = a ?? DEFAULT_EDITOR_VIEW
  const y = b ?? DEFAULT_EDITOR_VIEW
  return (
    x.preview === y.preview &&
    x.line === y.line &&
    x.top === y.top &&
    x.language === y.language &&
    x.encoding === y.encoding
  )
}

/** Appends a query tail to a non-empty position (home never carries one).
 * Writes `view` as given; callers pass a canonical view. */
export function withRouteQuery(
  position: string,
  query: { theater: boolean; view?: EditorViewState },
): string {
  if (position === "") return position
  const parts: string[] = []
  const view = query.view
  if (query.theater) parts.push("view=theater")
  else if (view?.preview) parts.push("view=preview")
  if (view) {
    if (view.line !== null) parts.push(`line=${view.line}`)
    if (view.top !== null) parts.push(`top=${view.top}`)
    if (view.language !== null) parts.push(`lang=${encodeURIComponent(view.language)}`)
    if (view.encoding !== null) parts.push(`enc=${encodeURIComponent(view.encoding)}`)
  }
  return parts.length === 0 ? position : `${position}?${parts.join("&")}`
}
