import { readFileSync } from "node:fs"
import { fileURLToPath } from "node:url"
import { describe, expect, it } from "vitest"

import { TEACHING_HINTS } from "./hintsApi"

describe("the hints' names", () => {
  it("are the ones dux lists, both ways", () => {
    const fixture = JSON.parse(
      readFileSync(
        fileURLToPath(
          new URL("../../../../dux-core/tests/fixtures/teaching_hints.json", import.meta.url),
        ),
        "utf8",
      ),
    ) as { hints: string[] }
    expect([...TEACHING_HINTS].sort()).toEqual([...fixture.hints].sort())
  })
})
