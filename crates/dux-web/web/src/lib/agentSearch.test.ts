import { readFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { describe, expect, it } from "vitest"

import {
  AGENT_MATCH_RANK,
  type AgentSearchFields,
  agentMatchLine,
  agentSearchLocation,
  matchAgent,
  matchCharRange,
  matchesSessionQuery,
  matchesTerminalQuery,
  normalizeQuery,
  REORDER_REFUSED_DURING_SEARCH,
  sessionSearchMatch,
} from "@/lib/agentSearch"
import type { SessionView, TerminalView } from "@/lib/types"

function makeSession(over: Partial<SessionView> & { id: string }): SessionView {
  return {
    workspace: {
      kind: "managed",
      project_id: "p1",
      branch_name: "main",
      initial_branch: "main",
      branch_provenance: "created",
      source_branch: "main",
      worktree_path: "/tmp/x",
    },
    title: null,
    provider: "claude",
    status: "active",
    auto_reopen_enabled: false,
    terminals: [],
    tabs: [],
    has_output: false,
    working: false,
    needs_attention: false,
    slot_tab_id: over.id,
    created_at: "2026-07-17T12:00:00Z",
    updated_at: "2026-07-17T12:00:00Z",
    ...over,
  } as SessionView
}

function makeTerminal(over: Partial<TerminalView> & { id: string }): TerminalView {
  return {
    label: "Terminal 1",
    has_output: false,
    foreground_cmd: null,
    ...over,
  } as TerminalView
}

describe("normalizeQuery", () => {
  it("trims and lowercases", () => {
    expect(normalizeQuery("  AuTh  ")).toBe("auth")
  })
})

describe("matchesSessionQuery", () => {
  const session = makeSession({
    id: "s1",
    title: "Auth refactor",
    workspace: {
      kind: "managed",
      project_id: "",
      branch_name: "feat/auth-v2",
      initial_branch: "",
      branch_provenance: "created",
      source_branch: "",
      worktree_path: "",
    },
    provider: "claude",
    tabs: [
      { id: "s1", provider: "claude", order: 0, working: false, needs_attention: false, has_output: false, has_live_process: true },
      { id: "t2", provider: "codex", order: 1, working: false, needs_attention: false, has_output: false, has_live_process: true },
    ],
  })

  it("matches everything for an empty query", () => {
    expect(matchesSessionQuery(session, "dux", "")).toBe(true)
    expect(matchesSessionQuery(session, "dux", "   ")).toBe(true)
  })

  it("matches on the display name", () => {
    expect(matchesSessionQuery(session, "dux", "refactor")).toBe(true)
  })

  it("falls back to the branch name when there is no title", () => {
    const noTitle = makeSession({
      id: "s2",
      title: null,
      workspace: {
        kind: "managed",
        project_id: "",
        branch_name: "og-images",
        initial_branch: "",
        branch_provenance: "created",
        source_branch: "",
        worktree_path: "",
      },
    })
    expect(matchesSessionQuery(noTitle, "website", "og-im")).toBe(true)
  })

  it("matches on the project name", () => {
    expect(matchesSessionQuery(session, "dux", "du")).toBe(true)
  })

  it("matches on the branch", () => {
    expect(matchesSessionQuery(session, "dux", "auth-v2")).toBe(true)
  })

  it("does NOT match on provider names (session or tab)", () => {
    // Provider names ("claude", "codex", ...) are far too generic as search
    // terms; a provider-only hit would surface almost every agent. Pins the
    // removal, in lockstep with the Rust vector `provider_names_do_not_match`.
    expect(matchesSessionQuery(session, "dux", "codex")).toBe(false)
    expect(matchesSessionQuery(session, "dux", "claude")).toBe(false)
  })

  it("does not match unrelated text", () => {
    expect(matchesSessionQuery(session, "dux", "zzz")).toBe(false)
  })

  // A standalone agent's row shows its FOLDER where an ordinary agent shows its
  // project, so that is the field the query matches. Its label is the name dux
  // derived from the folder, and it has no branch to fall back to. In lockstep
  // with the Rust vectors for `agent_search_location`.
  it("matches a standalone agent on its folder and its name", () => {
    const standalone = makeSession({
      id: "sa1",
      title: "My Notes",
      workspace: {
        kind: "folder",
        folder_path: "/home/someone/My Notes",
        folder_label: "~/My Notes",
        repo_status: "no_repo",
        quiet_reason: "This folder has no git repository.",
      },
    })
    // The location the row shows for this agent, resolved the way the row
    // resolves it, so the test cannot match a field the row never displays.
    const location = agentSearchLocation(standalone, () => "unused-project")
    expect(location).toBe("~/My Notes")
    expect(matchesSessionQuery(standalone, location, "notes")).toBe(true)
    expect(matchesSessionQuery(standalone, location, "~/my")).toBe(true)
    // It has no branch and no project, so neither is a way to reach it.
    expect(matchesSessionQuery(standalone, location, "unused-project")).toBe(
      false,
    )
    expect(matchesSessionQuery(standalone, location, "zzz")).toBe(false)
  })
})

describe("matchesTerminalQuery", () => {
  const terminal = makeTerminal({ id: "t1", label: "Terminal 2", foreground_cmd: "npm run dev" })

  it("matches on the running command", () => {
    expect(matchesTerminalQuery(terminal, "server-mode", "dux", "npm")).toBe(true)
  })

  it("matches on the owner label", () => {
    expect(matchesTerminalQuery(terminal, "server-mode", "dux", "server")).toBe(true)
  })

  it("matches on the project name", () => {
    expect(matchesTerminalQuery(terminal, "server-mode", "dux", "dux")).toBe(true)
  })

  it("does not match unrelated text", () => {
    expect(matchesTerminalQuery(terminal, "server-mode", "dux", "zzz")).toBe(false)
  })
})

// The highlight range helper, the TS twin of dux-core's `match_char_range`
// (shared vectors). CODE-POINT indices, never UTF-16 units or bytes, so a
// label with emoji or CJK highlights the right characters.
describe("matchCharRange", () => {
  it("finds a case-insensitive hit in code-point indices", () => {
    expect(matchCharRange("API-Refactor", "refactor")).toEqual({ start: 4, end: 12 })
    expect(matchCharRange("feature/login", "LOGIN")).toEqual({ start: 8, end: 13 })
    expect(matchCharRange("abc", "abc")).toEqual({ start: 0, end: 3 })
  })

  it("returns null for no hit or an empty/whitespace query", () => {
    expect(matchCharRange("api", "zzz")).toBeNull()
    expect(matchCharRange("api", "")).toBeNull()
    expect(matchCharRange("api", "   ")).toBeNull()
  })

  it("counts code points, not UTF-16 units, for astral-plane labels", () => {
    // The duck emoji is ONE code point (two UTF-16 units); "duck" starts at
    // code-point index 2 (emoji + space).
    expect(matchCharRange("🦆 duck", "duck")).toEqual({ start: 2, end: 6 })
    expect(matchCharRange("höhe-fix", "fix")).toEqual({ start: 5, end: 8 })
    expect(matchCharRange("日本語テスト", "語テ")).toEqual({
      start: 2,
      end: 4,
    })
  })
})

// The other half of `the_shared_agent_search_fixture_holds` in dux-core's
// `agent_search.rs`: the terminal UI and the browser find and order agents alike.
const fixture = JSON.parse(
  readFileSync(
    join(
      dirname(fileURLToPath(import.meta.url)),
      "../../../../dux-core/tests/fixtures/agent_search_cross_language.json",
    ),
    "utf8",
  ),
) as {
  agents: (AgentSearchFields & { id: string })[]
  reorder_refused: string
  cases: {
    what: string
    query: string
    first: string[]
    after: string[]
    lines: Record<string, { segments: unknown[]; highlight: [number, number] }>
  }[]
}

describe("the shared agent search fixture", () => {
  it("has cases", () => {
    expect(fixture.cases.length).toBeGreaterThan(0)
  })
  it("holds the sentence a refused reorder shows", () => {
    expect(REORDER_REFUSED_DURING_SEARCH).toBe(fixture.reorder_refused)
  })
  for (const c of fixture.cases) {
    it(c.what, () => {
      const found = fixture.agents
        .map((agent) => ({ id: agent.id, how: matchAgent(agent, c.query) }))
        .filter((hit) => hit.how !== null)
        .sort((a, b) => AGENT_MATCH_RANK[a.how!] - AGENT_MATCH_RANK[b.how!])
      expect(found.filter((hit) => hit.how === "direct").map((hit) => hit.id)).toEqual(c.first)
      expect(
        found.filter((hit) => hit.how === "pull_request_repository").map((hit) => hit.id),
      ).toEqual(c.after)
      const lines: Record<string, unknown> = {}
      for (const agent of fixture.agents) {
        const line = agentMatchLine(agent, c.query)
        if (line) {
          lines[agent.id] = {
            segments: line.prose,
            highlight: [line.highlight.start, line.highlight.end],
          }
        }
      }
      expect(lines).toEqual(c.lines)
    })
  }
})

// The browser reads an agent's pull requests from the shown and the hidden lists, and its
// repository from `own_repository`.
describe("sessionSearchMatch", () => {
  const pr = (owner_repo: string, number: number) =>
    ({ number, state: "open", title: "", url: "", overridden: false, host: "github.com", owner_repo }) as const
  it("finds an agent by a hidden pull request and by its own repository", () => {
    const withHidden = makeSession({
      id: "h1",
      prs: [pr("acme/web", 12)],
      prs_hidden: [pr("acme/infra", 4190)],
    })
    expect(sessionSearchMatch(withHidden, "web", "#419")).toBe("direct")
    expect(sessionSearchMatch(withHidden, "web", "infra")).toBe("pull_request_repository")
    const owner = makeSession({
      id: "o1",
      own_repository: { host: "github.com", owner_repo: "acme/infra" },
    })
    expect(sessionSearchMatch(owner, "proj", "acme/infra")).toBe("direct")
    expect(sessionSearchMatch(owner, "proj", "https://github.com/acme/infra")).toBe("direct")
    expect(sessionSearchMatch(owner, "proj", "#1")).toBeNull()
  })
})
