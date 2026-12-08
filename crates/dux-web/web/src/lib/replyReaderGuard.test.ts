import { readFileSync } from "node:fs"
import { relative } from "node:path"
import { fileURLToPath } from "node:url"
import { describe, expect, it } from "vitest"

import { sourceFilesUnder, withoutComments } from "@/test/sourceFiles"

// Every reply from dux is read by `lib/reply.ts`. This guard reads every source
// file under `src` (tests excluded) that sends a request itself (`fetch(` or
// `apiFetch(`) and fails on the marks of a module reading the reply on its own:
// its `ok` flag, its `json()` or `text()`, or `readErrorBody`.
//
// It reads text, not the program: a file that reads a reply another file
// fetched is invisible to it. `apiFetch.ts` is the transport under the reader,
// and reads a refusal only to hand the sign-in gate what it is about.

const root = fileURLToPath(new URL("../", import.meta.url))

const ALLOWED = new Set(["lib/reply.ts", "lib/apiFetch.ts"])

const SENDS = /\b(?:api)?[fF]etch\(/
const READS = /\.ok\b|\.json\(\)|\.text\(\)|\breadErrorBody\(/g
const STATUS_COMPARED = /\b(?:reply|resp|response)\.status\s*(?:===|!==|==|!=|<=|>=|<|>)/g
// A status taken apart first, whatever name it then goes by: an HTTP status
// number on either side of an equality or in a `case`, or a bare `status`
// ordered against a number. A field that holds a word, as
// `session.status === "active"` does, is none of these. The numbers are the
// ones HTTP gives meaning to; others that code compares (key code 229, the
// octets of an address) are not statuses.
const HTTP_STATUS = String.raw`(?:10[0-3]|20\d|226|30\d|4[0-2]\d|431|451|5[0-2]\d)`
const STATUS_NUMBER_TESTED = new RegExp(
  String.raw`(?:===|!==|==|!=)\s*${HTTP_STATUS}\b|\b${HTTP_STATUS}\s*(?:===|!==|==|!=)|\bcase\s+${HTTP_STATUS}\s*:|(?<![.\w])status\s*(?:<=|>=|<|>)\s*[1-5]\d\d\b`,
  "g",
)
const STATUS_PATTERNS = [STATUS_COMPARED, STATUS_NUMBER_TESTED]
// Test helpers build replies and are not the app's own code.
const SKIPPED_FOLDERS = ["test"]

describe("the one reader of dux's replies", () => {
  it("is the only place a module that sends a request reads its reply", () => {
    const findings: string[] = []
    for (const path of sourceFilesUnder(root)) {
      const file = relative(root, path)
      if (ALLOWED.has(file)) continue
      const source = withoutComments(readFileSync(path, "utf8"))
      if (!SENDS.test(source)) continue
      for (const match of source.matchAll(READS)) findings.push(`${file}: ${match[0]}`)
    }
    expect(findings).toEqual([])
  })

  it("is the only place that decides anything from a reply's status number", () => {
    const findings: string[] = []
    for (const path of sourceFilesUnder(root, SKIPPED_FOLDERS)) {
      const file = relative(root, path)
      if (ALLOWED.has(file)) continue
      const source = withoutComments(readFileSync(path, "utf8"))
      for (const pattern of STATUS_PATTERNS) {
        for (const match of source.matchAll(pattern)) findings.push(`${file}: ${match[0]}`)
      }
    }
    expect(findings).toEqual([])
  })

  it("sees a status taken apart first or held in a local name", () => {
    const seen = (code: string) => STATUS_PATTERNS.some((pattern) => code.match(pattern) !== null)
    expect(seen("const { status } = reply; if (status === 401) return")).toBe(true)
    expect(seen("const code = reply.status; if (code === 404) return")).toBe(true)
    expect(seen("if (404 === code) return")).toBe(true)
    expect(seen("switch (code) { case 401: break }")).toBe(true)
    expect(seen("if (status >= 500) return")).toBe(true)
    expect(seen('if (session.status === "active") return')).toBe(false)
    expect(seen("if (job.status < max) return")).toBe(false)
    expect(seen("if (event.keyCode === 229 || octet === 192) return")).toBe(false)
  })
})
