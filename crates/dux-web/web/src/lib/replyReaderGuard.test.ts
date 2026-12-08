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
    for (const path of sourceFilesUnder(root)) {
      const file = relative(root, path)
      if (ALLOWED.has(file)) continue
      const source = withoutComments(readFileSync(path, "utf8"))
      for (const match of source.matchAll(STATUS_COMPARED)) findings.push(`${file}: ${match[0]}`)
    }
    expect(findings).toEqual([])
  })
})
