import type { FileDiffHead } from "./fileApi"

// Mirrors `dux_core::diff::diff_head_banner` word for word (`en-US` comma
// grouping matches Rust); returns `""` when not truncated.
export function diffHeadBanner(head: FileDiffHead): string {
  if (!head.truncated) return ""
  const grouped = head.total_lines.toLocaleString("en-US")
  const lines = head.total_lines === 1 ? `${grouped} line` : `${grouped} lines`
  const total = head.total_is_at_least ? `more than ${lines}` : lines
  return (
    `Diff cut here: showing the first ${head.shown_lines.toLocaleString("en-US")} of ${total}. ` +
    "Open the file in your editor or run git diff to see the rest."
  )
}
