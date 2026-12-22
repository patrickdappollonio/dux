import { readFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { describe, expect, it } from "vitest"

import { ellipsizeWords } from "./nameCut"

// The other half of the pin in dux-core's `text_cut.rs`.
const fixture = JSON.parse(
  readFileSync(
    join(
      dirname(fileURLToPath(import.meta.url)),
      "../../../../dux-core/tests/fixtures/name_cut_cross_language.json",
    ),
    "utf8",
  ),
) as { cases: { text: string; budget: number; measure: string; cut: string }[] }

const segmenter = new Intl.Segmenter(undefined, { granularity: "grapheme" })
const graphemes = (text: string) => [...segmenter.segment(text)].map((s) => s.segment)

// The fixture's stand-in for display columns, defined as the Rust test does.
function columns(text: string): number {
  let width = 0
  for (const grapheme of graphemes(text)) {
    const first = grapheme.codePointAt(0) ?? 0
    const wide =
      (first >= 0x2e80 && first <= 0xa4cf) ||
      (first >= 0xac00 && first <= 0xd7a3) ||
      (first >= 0xf900 && first <= 0xfaff) ||
      (first >= 0xff00 && first <= 0xff60) ||
      (first >= 0x1f300 && first <= 0x1faff)
    width += wide ? 2 : 1
  }
  return width
}

const measures: Record<string, (text: string) => number> = {
  chars: (text) => [...text].length,
  graphemes: (text) => graphemes(text).length,
  columns,
}

describe("ellipsizeWords", () => {
  for (const { text, budget, measure, cut } of fixture.cases) {
    it(`cuts ${JSON.stringify(text)} to ${budget} ${measure}`, () => {
      expect(ellipsizeWords(text, budget, measures[measure])).toBe(cut)
    })
  }
})
