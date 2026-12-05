// Pure encoding menus, display labels, and notice helpers; the server handles
// decoding and returns canonical WHATWG encoding names.

import { chip, prose, type Prose } from "./prose"
import type { UnwritableReason } from "./fileApi"
import { assertNever } from "./assertNever"
import type { LaneOp } from "./editorLane"

export interface SaveEncoding {
  encoding: string
  bom: boolean
}

export const UTF8 = "UTF-8"

export const PLAIN_UTF8: SaveEncoding = { encoding: UTF8, bom: false }

interface EncodingEntry {
  // The canonical WHATWG name, exactly as the server reports it.
  name: string
  label: string
}

// Menu order: Unicode first, then legacy encodings grouped by script (all server-supported).
export const EDITOR_ENCODINGS: readonly EncodingEntry[] = [
  { name: "UTF-8", label: "UTF-8" },
  { name: "UTF-16LE", label: "UTF-16 LE" },
  { name: "UTF-16BE", label: "UTF-16 BE" },
  // The WHATWG decodes ISO-8859-1 as windows-1252, its superset, so the two
  // are one entry and the label says both.
  { name: "windows-1252", label: "Windows-1252 (ISO-8859-1)" },
  { name: "ISO-8859-15", label: "ISO-8859-15" },
  { name: "macintosh", label: "Mac Roman" },
  { name: "windows-1250", label: "Windows-1250 (Central European)" },
  { name: "ISO-8859-2", label: "ISO-8859-2 (Central European)" },
  { name: "windows-1251", label: "Windows-1251 (Cyrillic)" },
  { name: "KOI8-R", label: "KOI8-R (Cyrillic)" },
  { name: "KOI8-U", label: "KOI8-U (Cyrillic)" },
  { name: "IBM866", label: "CP866 (Cyrillic)" },
  { name: "windows-1253", label: "Windows-1253 (Greek)" },
  { name: "windows-1254", label: "Windows-1254 (Turkish)" },
  { name: "windows-1255", label: "Windows-1255 (Hebrew)" },
  { name: "windows-1256", label: "Windows-1256 (Arabic)" },
  { name: "windows-1257", label: "Windows-1257 (Baltic)" },
  { name: "windows-1258", label: "Windows-1258 (Vietnamese)" },
  { name: "windows-874", label: "Windows-874 (Thai)" },
  { name: "Shift_JIS", label: "Shift_JIS (Japanese)" },
  { name: "EUC-JP", label: "EUC-JP (Japanese)" },
  { name: "ISO-2022-JP", label: "ISO-2022-JP (Japanese)" },
  { name: "GBK", label: "GBK (Simplified Chinese)" },
  { name: "gb18030", label: "GB18030 (Simplified Chinese)" },
  { name: "Big5", label: "Big5 (Traditional Chinese)" },
  { name: "EUC-KR", label: "EUC-KR (Korean)" },
]

// The status bar's short names: the menus can afford the script in brackets,
// the bar cannot.
const SHORT_LABELS: Record<string, string> = {
  "windows-1252": "Windows-1252",
  macintosh: "Mac Roman",
  IBM866: "CP866",
  gb18030: "GB18030",
}

function entryLabel(name: string): string {
  return EDITOR_ENCODINGS.find((e) => e.name === name)?.label ?? name
}

// Short label for the status bar and notices; spells out BOM only for UTF-8
// because auto-detected UTF-16 always carries one.
export function encodingLabel(encoding: string, bom: boolean): string {
  if (encoding === UTF8) return bom ? "UTF-8 with BOM" : "UTF-8"
  const short = SHORT_LABELS[encoding] ?? entryLabel(encoding).replace(/ \(.*\)$/, "")
  return short
}

export function isUtf16(encoding: string): boolean {
  return encoding === "UTF-16LE" || encoding === "UTF-16BE"
}

// The rows "Reopen with encoding" offers. A mark is read whatever was asked
// for, so there is no "with BOM" row here.
export const REOPEN_CHOICES: readonly { encoding: string; label: string }[] =
  EDITOR_ENCODINGS.map((e) => ({ encoding: e.name, label: e.label }))

// UTF-16 always writes a BOM so the next open recognises it instead of seeing
// raw NUL bytes and classifying the file as binary.
export const SAVE_CHOICES: readonly (SaveEncoding & { label: string })[] = [
  { encoding: UTF8, bom: false, label: "UTF-8" },
  { encoding: UTF8, bom: true, label: "UTF-8 with BOM" },
  ...EDITOR_ENCODINGS.filter((e) => e.name !== UTF8).map((e) => ({
    encoding: e.name,
    bom: isUtf16(e.name),
    label: e.label,
  })),
]

export function sameSaveEncoding(a: SaveEncoding, b: SaveEncoding): boolean {
  return a.encoding === b.encoding && a.bom === b.bom
}

export interface BufferEncodingFields {
  encoding: string
  bom: boolean
  encodingFallback: boolean
  encodingRequested: string | null
}

// Ordinary saves leave state intact; conversions clear fallback and record
// `encodingRequested` so future reloads keep encodings that have no BOM.
export function encodingAfterSave(
  prev: BufferEncodingFields,
  saved: SaveEncoding,
): BufferEncodingFields {
  if (sameSaveEncoding(saved, { encoding: prev.encoding, bom: prev.bom })) {
    return prev
  }
  return {
    encoding: saved.encoding,
    bom: saved.bom,
    encodingFallback: false,
    encodingRequested: saved.encoding,
  }
}

export function unmappableNotice(
  path: string,
  refusal: { character: string; line: number; column: number; encoding: string },
): Prose {
  const codePoint = refusal.character.codePointAt(0)
  const hex =
    codePoint === undefined
      ? ""
      : ` (U+${codePoint.toString(16).toUpperCase().padStart(4, "0")})`
  return prose`Couldn't save ${chip(path)}: ${chip(refusal.character)}${hex} on line ${refusal.line}, column ${refusal.column} can't be written in ${encodingLabel(refusal.encoding, false)}, so nothing was written. Remove it, or use Save with encoding to convert the file to UTF-8.`
}

// Dismissals last for the page session (surviving editor close/reopen);
// `unwritable` notices are non-dismissable because they explain why saving is blocked.

export type EncodingNoticeKind =
  | "fallback"
  | "unwritable"
  | "looks_utf8"
  | "mixed_eol"

export interface EncodingNotice {
  kind: EncodingNoticeKind
  message: Prose
  dismissable: boolean
}

// The buffer facts the notices read. Structural, so this module stays free of
// the buffer model.
export interface NoticeFacts {
  encoding: string
  bom: boolean
  encodingFallback: boolean
  unwritable: UnwritableReason | null
  mixedEol: boolean
  eol: "LF" | "CRLF" | null
  looksLikeUtf8: boolean
}

const dismissedNotices = new Set<string>()

function noticeKey(rootKey: string, path: string, kind: EncodingNoticeKind): string {
  return `${rootKey}\u0000${path}\u0000${kind}`
}

export function noticeDismissed(
  rootKey: string,
  path: string,
  kind: EncodingNoticeKind,
): boolean {
  return dismissedNotices.has(noticeKey(rootKey, path, kind))
}

export function dismissNotice(
  rootKey: string,
  path: string,
  kind: EncodingNoticeKind,
): void {
  dismissedNotices.add(noticeKey(rootKey, path, kind))
}

// For tests only: the set is page-lifetime state.
export function resetEncodingNotices(): void {
  dismissedNotices.clear()
}

export function encodingNotices(
  path: string,
  facts: NoticeFacts,
  dismissed: (kind: EncodingNoticeKind) => boolean,
): EncodingNotice[] {
  const label = encodingLabel(facts.encoding, facts.bom)
  const all: EncodingNotice[] = []
  if (facts.unwritable === "round_trip") {
    all.push({
      kind: "unwritable",
      dismissable: false,
      message: prose`${chip(path)} opened read-only: ${label} can’t write it back without changing bytes you didn’t touch. To edit it, reopen it in another encoding from the status bar, or convert it there with Save with encoding.`,
    })
  } else if (facts.unwritable === "doubled_mark") {
    all.push({
      kind: "unwritable",
      dismissable: false,
      message: prose`${chip(path)} opened read-only: it starts with two byte-order marks and the editor keeps only one, so a save would drop the other. To edit it, reopen it in another encoding from the status bar.`,
    })
  } else if (facts.unwritable === "leading_mark") {
    all.push({
      kind: "unwritable",
      dismissable: false,
      message: prose`${chip(path)} opened read-only: in ${label} its text starts with the character U+FEFF, which the editor drops, so a save would lose it, and a conversion to UTF-8 or UTF-16 is refused for the same reason. Edit it outside dux, or reopen it in another encoding from the status bar if it was not meant to be ${label}.`,
    })
  }
  if (facts.encodingFallback) {
    all.push({
      kind: "fallback",
      dismissable: true,
      message: prose`${chip(path)} isn’t valid UTF-8, so it opened as ${label}. If the text looks wrong, pick its encoding from the status bar.`,
    })
  }
  if (facts.looksLikeUtf8) {
    all.push({
      kind: "looks_utf8",
      dismissable: true,
      message: prose`${chip(path)} is open as ${label}, but it looks like valid UTF-8 now. If the text looks wrong, pick its encoding from the status bar.`,
    })
  }
  // A file read-only for its encoding is included: converting it writes every
  // line ending in the one style too.
  if (facts.mixedEol) {
    all.push({
      kind: "mixed_eol",
      dismissable: true,
      message: prose`${chip(path)} mixes line endings. Saving it writes every line ending as ${facts.eol ?? "LF"}.`,
    })
  }
  return all.filter((n) => !n.dismissable || !dismissed(n.kind))
}

export function encodingBusyReason(op: LaneOp): string {
  switch (op) {
    case "save":
    case "convert":
      return "This file is being saved. Choose an encoding once the save has finished."
    case "reopen":
      return "This file is being reopened in another encoding. Choose an encoding once it has finished."
    case "reload":
      return "This file is being reloaded from disk. Choose an encoding once it has finished."
    case "freshness":
      return "This file is being checked against the disk. Choose an encoding once it has finished."
    default:
      return assertNever(op)
  }
}
