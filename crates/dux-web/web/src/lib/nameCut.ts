// Twin of `dux_core::text_cut`, pinned by `name_cut_cross_language.json`.

/** The mark a cut text ends in. */
export const ELLIPSIS = "…"

/** Rust's `char::is_whitespace` (Unicode White_Space), which JavaScript's `\s`
 *  is not: `\s` adds U+FEFF and leaves out U+0085. */
export const WHITE_SPACE =
  "\\t\\n\\v\\f\\r \\u0085\\u00a0\\u1680\\u2000-\\u200a\\u2028\\u2029\\u202f\\u205f\\u3000"

const IS_WHITE_SPACE = new RegExp(`[${WHITE_SPACE}]`)

const graphemes = new Intl.Segmenter(undefined, { granularity: "grapheme" })

/** `text` cut to fit `budget` as measured by `width`, with `…` after a cut: at
 *  the longest run of whole words (split at whitespace) that fits with the
 *  mark, else mid-word at the longest run of whole grapheme clusters, else the
 *  mark alone if it fits, else nothing. */
export function ellipsizeWords(
  text: string,
  budget: number,
  width: (text: string) => number,
): string {
  if (width(text) <= budget) return text
  const fits = (prefix: string) => width(prefix + ELLIPSIS) <= budget

  const chars = [...text]
  let words: string | null = null
  let prefix = ""
  for (let i = 0; i < chars.length; i++) {
    prefix += chars[i]
    const wordEnds =
      !IS_WHITE_SPACE.test(chars[i]) &&
      (i + 1 === chars.length || IS_WHITE_SPACE.test(chars[i + 1]))
    if (!wordEnds) continue
    if (!fits(prefix)) break
    words = prefix
  }
  if (words !== null) return words + ELLIPSIS

  let kept: string | null = null
  prefix = ""
  for (const { segment } of graphemes.segment(text)) {
    prefix += segment
    if (!fits(prefix)) break
    kept = prefix
  }
  if (kept !== null) return kept.replace(new RegExp(`[${WHITE_SPACE}]+$`), "") + ELLIPSIS

  return width(ELLIPSIS) <= budget ? ELLIPSIS : ""
}
