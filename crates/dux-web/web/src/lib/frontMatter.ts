// Minimal YAML front-matter reader for markdown preview: handles scalars, lists, and one-level maps.
// Unsupported constructs fall back to raw text without throwing or dropping content.

export type FrontMatterScalar = string | number | boolean | null
export type FrontMatterValue = FrontMatterScalar | FrontMatterScalar[]

export interface FrontMatterRow {
  // Nested maps flatten one level to `parent.child`.
  key: string
  value: FrontMatterValue
}

export interface FrontMatterSplit {
  rows: FrontMatterRow[]
  // Raw block text when non-empty front matter yielded no rows; callers display it verbatim.
  unreadable: string | null
  body: string
}

export function splitFrontMatter(content: string): FrontMatterSplit | null {
  const lines = stripByteOrderMark(content).split("\n").map(stripCarriageReturn)
  if (lines.length === 0) return null
  if (lines[0].trimEnd() !== "---") return null
  let end = -1
  for (let i = 1; i < lines.length; i += 1) {
    const line = lines[i].trimEnd()
    if (line === "---" || line === "...") {
      end = i
      break
    }
  }
  if (end === -1) return null
  const block = lines.slice(1, end)
  const rows = parseFrontMatterBlock(block)
  const kept = trimBlankEdges(block)
  const hasContent = kept.some((line) => !isIgnorable(line))
  return {
    rows,
    unreadable: rows.length === 0 && hasContent ? kept.join("\n") : null,
    body: lines.slice(end + 1).join("\n"),
  }
}

// Parses lines between opening and closing front-matter fences.
export function parseFrontMatterBlock(lines: string[]): FrontMatterRow[] {
  const rows: FrontMatterRow[] = []
  let i = 0
  while (i < lines.length) {
    const line = lines[i]
    if (isIgnorable(line) || indentOf(line) > 0) {
      i += 1
      continue
    }
    const entry = splitKey(line)
    if (entry === null) {
      i += 1
      continue
    }
    const block: string[] = []
    let j = i + 1
    while (j < lines.length && (isBlank(lines[j]) || indentOf(lines[j]) > 0)) {
      block.push(lines[j])
      j += 1
    }
    pushEntry(rows, entry.key, entry.rest, trimBlankEdges(block))
    i = j
  }
  return rows
}

export function formatFrontMatterValue(value: FrontMatterValue): string {
  if (Array.isArray(value)) return value.map(formatScalar).join(", ")
  return formatScalar(value)
}

function formatScalar(value: FrontMatterScalar): string {
  // Render null as empty rather than "null" so omitted values do not look authored.
  if (value === null) return ""
  if (typeof value === "boolean") return value ? "true" : "false"
  if (typeof value === "number") return String(value)
  return value
}

function pushEntry(
  rows: FrontMatterRow[],
  key: string,
  rest: string,
  block: string[],
): void {
  if (rest === "|" || rest === ">" || /^[|>][-+\d]*$/.test(rest)) {
    rows.push({ key, value: foldBlockScalar(rest, block) })
    return
  }
  if (rest !== "") {
    rows.push({ key, value: parseScalarOrList(rest) })
    return
  }
  if (block.length === 0) {
    rows.push({ key, value: null })
    return
  }
  const first = block.find((line) => !isIgnorable(line))
  if (first === undefined) {
    rows.push({ key, value: null })
    return
  }
  if (isListItem(first)) {
    const items = readBlockList(block)
    rows.push({ key, value: items ?? rawText(block) })
    return
  }
  const nested = readNestedMap(key, block)
  if (nested.length > 0) {
    rows.push(...nested)
    return
  }
  rows.push({ key, value: rawText(block) })
}

function readNestedMap(parent: string, block: string[]): FrontMatterRow[] {
  const base = indentOf(block.find((line) => !isIgnorable(line)) ?? "")
  const rows: FrontMatterRow[] = []
  let i = 0
  while (i < block.length) {
    const line = block[i]
    if (isIgnorable(line)) {
      i += 1
      continue
    }
    // Mis-indented sibling; bail out so the caller falls back to raw text instead of dropping lines.
    if (indentOf(line) !== base) return []
    const entry = splitKey(line)
    if (entry === null) return []
    const inner = childBlock(block, i + 1, base)
    const held = nestedEntryValue(entry.rest, trimBlankEdges(inner))
    if (held === null) return []
    rows.push({ key: `${parent}.${entry.key}`, value: held.value })
    i += 1 + inner.length
  }
  return rows
}

export function childBlock(block: string[], from: number, base: number): string[] {
  const inner: string[] = []
  let j = from
  while (j < block.length && (isBlank(block[j]) || indentOf(block[j]) > base)) {
    inner.push(block[j])
    j += 1
  }
  return inner
}

// Returns `null` when the block cannot be flattened (distinguished from `{ value: null }`).
export function nestedEntryValue(
  rest: string,
  block: string[],
): { value: FrontMatterValue } | null {
  if (rest !== "") return { value: parseScalarOrList(rest) }
  if (block.length === 0) return { value: null }
  if (isListItem(block.find((l) => !isIgnorable(l)) ?? "")) {
    const items = readBlockList(block)
    return items === null ? null : { value: items }
  }
  return { value: rawText(block) }
}

// Returns null if any non-ignorable line is not a plain `- ` item, falling back to raw text.
function readBlockList(block: string[]): FrontMatterScalar[] | null {
  const items: FrontMatterScalar[] = []
  for (const line of block) {
    if (isIgnorable(line)) continue
    if (!isListItem(line)) return null
    items.push(parseScalar(line.trimStart().replace(/^-\s*/, "")))
  }
  return items
}

function foldBlockScalar(marker: string, block: string[]): string {
  const base = indentOf(block.find((line) => !isBlank(line)) ?? "")
  const body = block.map((line) => line.slice(base))
  const joiner = marker.startsWith(">") ? " " : "\n"
  return body.join(joiner).trim()
}

function rawText(block: string[]): string {
  return block
    .filter((line) => !isBlank(line))
    .map((line) => line.trim())
    .join(" ")
}

function parseScalarOrList(text: string): FrontMatterValue {
  const flow = parseFlowList(text)
  return flow === null ? parseScalar(text) : flow
}

function parseFlowList(text: string): FrontMatterScalar[] | null {
  if (!text.startsWith("[") || !text.endsWith("]")) return null
  const inner = text.slice(1, -1).trim()
  if (inner === "") return []
  const items = splitFlowItems(inner)
  return items === null ? null : items.map((item) => parseScalar(item.trim()))
}

// Splits top-level comma items inside a flow list; returns null on unterminated quotes or nested brackets.
export function splitFlowItems(inner: string): string[] | null {
  const items: string[] = []
  let current = ""
  let quote: string | null = null
  for (const ch of inner) {
    if (quote !== null) {
      current += ch
      if (ch === quote) quote = null
      continue
    }
    if (isQuoteMark(ch)) {
      quote = ch
      current += ch
      continue
    }
    if (isFlowBracket(ch)) return null
    if (ch === ",") {
      items.push(current)
      current = ""
      continue
    }
    current += ch
  }
  if (quote !== null) return null
  items.push(current)
  return items
}

function isQuoteMark(ch: string): boolean {
  return ch === '"' || ch === "'"
}

function isFlowBracket(ch: string): boolean {
  return ch === "[" || ch === "]" || ch === "{" || ch === "}"
}

export function parseScalar(text: string): FrontMatterScalar {
  const trimmed = text.trim()
  const quoted = unquote(trimmed)
  if (quoted !== null) return quoted
  const bare = stripTrailingComment(trimmed)
  // Retry unquoting once a trailing comment is stripped from the end of a quoted scalar.
  const quotedBeforeComment = bare === trimmed ? null : unquote(bare)
  if (quotedBeforeComment !== null) return quotedBeforeComment
  if (bare === "" || bare === "~") return null
  if (/^null$/i.test(bare)) return null
  if (/^(true|yes|on)$/i.test(bare)) return true
  if (/^(false|no|off)$/i.test(bare)) return false
  if (/^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$/.test(bare)) {
    const n = Number(bare)
    // Keep numbers as strings when JS formatting alters them (e.g. "007", "1.10", "-0").
    if (Number.isFinite(n) && String(n) === bare) return n
  }
  return bare
}

function unquote(text: string): string | null {
  if (text.length < 2) return null
  const q = text[0]
  if (q !== '"' && q !== "'") return null
  if (!text.endsWith(q)) return null
  const inner = text.slice(1, -1)
  if (q === "'") {
    if (/(^|[^'])'($|[^'])/.test(inner)) return null
    return inner.replace(/''/g, "'")
  }
  let out = ""
  for (let i = 0; i < inner.length; i += 1) {
    const ch = inner[i]
    if (ch === "\\" && i + 1 < inner.length) {
      const next = inner[i + 1]
      out += next === "n" ? "\n" : next === "t" ? "\t" : next
      i += 1
      continue
    }
    if (ch === '"') return null
    out += ch
  }
  return out
}

// YAML requires whitespace before `#`, keeping URL fragments like `http://host/page#anchor` intact.
function stripTrailingComment(text: string): string {
  const at = text.search(/\s#/)
  return at === -1 ? text : text.slice(0, at).trimEnd()
}

function splitKey(line: string): { key: string; rest: string } | null {
  const text = line.trim()
  let quote: string | null = null
  for (let i = 0; i < text.length; i += 1) {
    const ch = text[i]
    if (quote !== null) {
      if (ch === quote) quote = null
      continue
    }
    if (ch === '"' || ch === "'") {
      quote = ch
      continue
    }
    if (ch === ":" && (i + 1 === text.length || /\s/.test(text[i + 1]))) {
      const rawKey = text.slice(0, i).trim()
      if (rawKey === "") return null
      return {
        key: unquote(rawKey) ?? rawKey,
        rest: text.slice(i + 1).trim(),
      }
    }
  }
  return null
}

function isListItem(line: string): boolean {
  const text = line.trimStart()
  return text === "-" || text.startsWith("- ")
}

function isBlank(line: string): boolean {
  return line.trim() === ""
}

function isIgnorable(line: string): boolean {
  return isBlank(line) || line.trimStart().startsWith("#")
}

function indentOf(line: string): number {
  return line.length - line.trimStart().length
}

function trimBlankEdges(lines: string[]): string[] {
  let start = 0
  let end = lines.length
  while (start < end && isBlank(lines[start])) start += 1
  while (end > start && isBlank(lines[end - 1])) end -= 1
  return lines.slice(start, end)
}

function stripByteOrderMark(content: string): string {
  return content.startsWith("﻿") ? content.slice(1) : content
}

function stripCarriageReturn(line: string): string {
  return line.endsWith("\r") ? line.slice(0, -1) : line
}
