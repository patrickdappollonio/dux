import type { ReactNode } from "react"

import { MatchHighlight } from "@/components/MatchHighlight"
import { InlineCode } from "@/components/ui/inline-code"
import { chip, type Prose } from "@/lib/prose"
import { matchCharRanges, type CharRange } from "@/lib/searchMatch"

interface InlineSegment {
  text: string
  code: boolean
}

// Splits single-backtick spans; an unmatched trailing backtick stays literal text.
function inlineSegments(text: string): InlineSegment[] {
  const parts = text.split("`")
  const total = parts.length
  const hasDanglingBacktick = total % 2 === 0
  const segments: InlineSegment[] = []
  parts.forEach((part, index) => {
    const isLastPart = index === total - 1
    if (index % 2 === 1 && !(hasDanglingBacktick && isLastPart)) {
      segments.push({ text: part, code: true })
      return
    }
    const literal = hasDanglingBacktick && isLastPart ? `\`${part}` : part
    if (literal.length > 0) segments.push({ text: literal, code: false })
  })
  return segments
}

/** The same spans as `renderInlineCode`, as prose for a notice; dux-authored copy only. */
export function inlineCodeProse(text: string): Prose {
  return inlineSegments(text).map((segment) => (segment.code ? chip(segment.text) : segment.text))
}

/** Rendered text with delimiting backticks stripped, for search matching against visible text. */
export function inlineCodeDisplayText(text: string): string {
  return inlineSegments(text)
    .map((segment) => segment.text)
    .join("")
}

// Renders single-backtick spans as `<InlineCode>`; call only on dux-authored copy, not user text.
// When `needles` is non-empty, highlights matches across plain and code-chip boundaries.
export function renderInlineCode(text: string, needles: readonly string[] = []): ReactNode[] {
  const segments = inlineSegments(text)
  if (segments.length === 0) return [text]
  const ranges = needles.length > 0 ? matchCharRanges(inlineCodeDisplayText(text), needles) : []

  let offset = 0
  return segments.map((segment, index) => {
    const length = Array.from(segment.text).length
    const local: CharRange[] = ranges
      .filter((r) => r.end > offset && r.start < offset + length)
      .map((r) => ({
        start: Math.max(r.start, offset) - offset,
        end: Math.min(r.end, offset + length) - offset,
      }))
    offset += length
    if (segment.code) {
      return (
        <InlineCode key={index}>
          {local.length > 0 ? <MatchHighlight text={segment.text} ranges={local} /> : segment.text}
        </InlineCode>
      )
    }
    return local.length > 0 ? (
      <MatchHighlight key={index} text={segment.text} ranges={local} />
    ) : (
      segment.text
    )
  })
}
