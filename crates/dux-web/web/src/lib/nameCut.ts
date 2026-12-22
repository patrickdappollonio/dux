// Twin of `dux_core::text_cut`, pinned by `name_cut_cross_language.json`.

/** The mark a cut text ends in. */
export const ELLIPSIS = "…"

/** Rust's `char::is_whitespace` (Unicode White_Space), which JavaScript's `\s`
 *  is not: `\s` adds U+FEFF and leaves out U+0085. */
export const WHITE_SPACE =
  "\\t\\n\\v\\f\\r \\u0085\\u00a0\\u1680\\u2000-\\u200a\\u2028\\u2029\\u202f\\u205f\\u3000"

const ONLY_WHITE_SPACE = new RegExp(`^[${WHITE_SPACE}]+$`)

const graphemes = new Intl.Segmenter(undefined, { granularity: "grapheme" })

/** A grapheme of only whitespace separates words; one that joins whitespace
 *  to something else is part of a word. */
const isSpace = (grapheme: string) => ONLY_WHITE_SPACE.test(grapheme)

/** `text` cut to fit `budget` as measured by `width`, with `…` after a cut: at
 *  the longest run of whole words (split at graphemes of only whitespace) that
 *  fits with the mark, else mid-word at the longest run of whole grapheme
 *  clusters without the whitespace graphemes at its end, else the mark alone
 *  if it fits, else nothing. */
export function ellipsizeWords(
  text: string,
  budget: number,
  width: (text: string) => number,
): string {
  if (width(text) <= budget) return text
  const fits = (prefix: string) => width(prefix + ELLIPSIS) <= budget
  const segments = [...graphemes.segment(text)].map(({ segment }) => segment)

  let words: string | null = null
  let prefix = ""
  for (let i = 0; i < segments.length; i++) {
    prefix += segments[i]
    const wordEnds =
      !isSpace(segments[i]) && (i + 1 === segments.length || isSpace(segments[i + 1]))
    if (!wordEnds) continue
    if (!fits(prefix)) break
    words = prefix
  }
  if (words !== null) return words + ELLIPSIS

  let kept: string[] | null = null
  for (let i = 0; i < segments.length; i++) {
    if (!fits(segments.slice(0, i + 1).join(""))) break
    kept = segments.slice(0, i + 1)
  }
  if (kept !== null) {
    while (kept.length > 0 && isSpace(kept[kept.length - 1])) kept.pop()
    return kept.join("") + ELLIPSIS
  }

  return width(ELLIPSIS) <= budget ? ELLIPSIS : ""
}
