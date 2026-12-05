import type { CharRange } from "@/lib/searchMatch"

// Highlights sorted, disjoint Unicode code-point ranges (from lib/searchMatch.ts) in text.
export function MatchHighlight({
  text,
  ranges,
}: {
  text: string
  ranges: readonly CharRange[]
}) {
  if (ranges.length === 0) return <>{text}</>
  const chars = Array.from(text)
  const parts: React.ReactNode[] = []
  let cursor = 0
  for (const { start, end } of ranges) {
    const from = Math.max(start, cursor)
    const to = Math.min(end, chars.length)
    if (from >= to) continue
    if (from > cursor) parts.push(chars.slice(cursor, from).join(""))
    parts.push(
      <mark
        key={from}
        className="rounded-[2px] bg-dux-search-match text-dux-search-match-foreground"
      >
        {chars.slice(from, to).join("")}
      </mark>,
    )
    cursor = to
  }
  if (cursor < chars.length) parts.push(chars.slice(cursor).join(""))
  return <>{parts}</>
}
