import { readFileSync } from "node:fs"
import { relative } from "node:path"
import { fileURLToPath } from "node:url"
import { describe, expect, it } from "vitest"

import { sourceFilesUnder, withoutComments } from "@/test/sourceFiles"

// A dialog's warning, refusal or destructive consequence about its whole action
// is a `DialogCallout`, and a field's own message is field text. This guard
// reads every source file that uses `DialogCallout` (tests excluded) and fails
// on a bare `text-destructive` or `text-dux-warning` class in it, comments
// dropped: a dialog that has the callout does not also draw its statements in
// colour. A file joins the guard by importing the callout, so it has no list.
//
// What it cannot see, because it reads text and not the program:
// - a dialog that has no callout yet: `errorLineGuard.test.ts` holds every bare
//   red class in the source to a named reason, and nothing holds the yellow one;
// - a state variant such as `hover:text-destructive`, deliberately not counted,
//   or one with a slash such as `text-destructive/90`;
// - a colour painted another way: a style attribute, `text-red-*`, or a class
//   built from parts at runtime.

const root = fileURLToPath(new URL("../", import.meta.url))

const BARE = /(?<![:\w/-])text-(?:destructive|dux-warning)(?![\w/-])/

export function colouredLines(source: string): string[] {
  return withoutComments(source)
    .split("\n")
    .filter((line) => BARE.test(line))
    .map((line) => line.trim())
}

function filesWithTheCallout(): { file: string; source: string }[] {
  return sourceFilesUnder(root)
    .map((path) => ({ file: relative(root, path), source: readFileSync(path, "utf8") }))
    .filter(({ file, source }) => file !== "components/DialogCallout.tsx" && /\bDialogCallout\b/.test(source))
}

describe("a dialog with a callout draws no coloured text beside it", () => {
  it("holds every file that uses DialogCallout to it", () => {
    const files = filesWithTheCallout()
    expect(files.length, "no file uses DialogCallout: the guard reads nothing").toBeGreaterThan(0)
    expect(
      files.flatMap(({ file, source }) => colouredLines(source).map((line) => `${file}: ${line}`)),
      "say it in the DialogCallout, or keep a field's own message as ErrorLine",
    ).toEqual([])
  })

  it("sees both colours and ignores variants and comments", () => {
    expect(colouredLines(`<p className="text-sm text-destructive">x</p>`)).toHaveLength(1)
    expect(colouredLines(`<p className={cn("a", on && "text-dux-warning")} />`)).toHaveLength(1)
    expect(colouredLines(`<b className="hover:text-destructive text-destructive/70 text-dux-warning-x" />`)).toEqual([])
    expect(colouredLines(`// text-destructive\n/* text-dux-warning */`)).toEqual([])
  })
})
