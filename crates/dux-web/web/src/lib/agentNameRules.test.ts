import { readFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { describe, expect, it } from "vitest"

import {
  AGENT_NAME_MAX_CHARS,
  agentNameRefusal,
  deriveBranchName,
  normalizeAgentName,
  standaloneFolderName,
} from "./agentName"

// The other half of the pin in dux-core's `agent_name.rs`, which also asks git
// to accept every branch.
const fixture = JSON.parse(
  readFileSync(
    join(
      dirname(fileURLToPath(import.meta.url)),
      "../../../../dux-core/tests/fixtures/agent_name_rules_cross_language.json",
    ),
    "utf8",
  ),
) as {
  max_chars: number
  names: { raw: string; normalized?: string; refused?: string; chars?: number }[]
  branches: { name: string; branch: string | null }[]
  folders: { name: string; folder: string | null }[]
}

describe("agent name rules", () => {
  it("caps names at the shared limit", () => {
    expect(AGENT_NAME_MAX_CHARS).toBe(fixture.max_chars)
  })

  for (const { raw, normalized, refused, chars } of fixture.names) {
    it(`judges ${JSON.stringify(raw)}`, () => {
      const expected =
        refused === undefined
          ? null
          : refused === "too_long"
            ? { kind: "too_long", chars }
            : { kind: refused }
      expect(agentNameRefusal(raw)).toEqual(expected)
      if (normalized !== undefined) expect(normalizeAgentName(raw)).toBe(normalized)
    })
  }

  for (const { name, branch } of fixture.branches) {
    it(`derives the branch of ${JSON.stringify(name)}`, () => {
      expect(deriveBranchName(name)).toBe(branch)
    })
  }

  // Rust strings cannot hold a lone surrogate, so this case is the browser's
  // alone and is not in the fixture.
  it("refuses a lone surrogate", () => {
    expect(agentNameRefusal("a\uD800b")).toEqual({ kind: "invisible" })
    expect(deriveBranchName("a\uD800b")).toBeNull()
    expect(standaloneFolderName("a\uDFFF")).toBeNull()
  })

  for (const { name, folder } of fixture.folders) {
    it(`names the folder of ${JSON.stringify(name)}`, () => {
      expect(standaloneFolderName(name)).toBe(folder)
    })
  }
})
