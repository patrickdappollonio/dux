import { describe, expect, it } from "vitest"

import type { DropPasteProfile } from "@/lib/fileDrop"
import type { AgentTabView, SessionView } from "@/lib/types"
import {
  PROVIDER_MARK_PROGRAMS,
  providerMarkForProgram,
  providerMarkForProvider,
  providerMarkForSession,
  providerMarkForShownTab,
  providerMarkForTab,
} from "@/lib/providerMark"

const profile = (command: string, form = "bare"): DropPasteProfile => ({
  form,
  command_name: command,
})

// The reviewed set: one icon file per tool, matched by the program's file name.
// `agent` is deliberately absent even though the Cursor icon's source lists it,
// because it names too many unrelated programs to identify one tool.
const EXPECTED: Record<string, readonly string[]> = {
  claude: ["claude"],
  codex: ["codex"],
  gemini: ["gemini"],
  agy: ["agy"],
  copilot: ["copilot"],
  opencode: ["opencode"],
  grok: ["grok"],
  "cursor-agent": ["cursor-agent"],
  goose: ["goose"],
  amp: ["amp"],
  qwen: ["qwen"],
  kimi: ["kimi"],
  cline: ["cline"],
  "kiro-cli": ["kiro-cli"],
  kilo: ["kilo", "kilocode"],
  vibe: ["vibe"],
  droid: ["droid"],
  auggie: ["auggie"],
}

function tab(over: Partial<AgentTabView> & { id: string }): AgentTabView {
  return {
    provider: "claude",
    order: 0,
    working: false,
    typing: false,
    needs_attention: false,
    has_output: false,
    has_live_process: true,
    ...over,
  } as AgentTabView
}

function session(over: Partial<SessionView> & { id: string }): SessionView {
  return {
    provider: "claude",
    tabs: [],
    slot_tab_id: over.id,
    ...over,
  } as SessionView
}

describe("providerMarkForProgram", () => {
  it("matches exactly the reviewed programs to their marks", () => {
    expect(PROVIDER_MARK_PROGRAMS).toEqual(EXPECTED)
    for (const [mark, programs] of Object.entries(EXPECTED)) {
      for (const program of programs) {
        expect(providerMarkForProgram(program)).toBe(mark)
      }
    }
  })

  it("leaves a generic program name on the robot", () => {
    expect(providerMarkForProgram("agent")).toBeNull()
  })

  it("matches case-sensitively, as program names on disk do on Linux", () => {
    expect(providerMarkForProgram("Claude")).toBeNull()
    expect(providerMarkForProgram("CLAUDE")).toBeNull()
  })

  it("leaves an unknown, empty or absent program on the robot", () => {
    expect(providerMarkForProgram("aider")).toBeNull()
    expect(providerMarkForProgram("")).toBeNull()
    expect(providerMarkForProgram(undefined)).toBeNull()
    // A program file may be named after an Object prototype member; that must
    // not resolve to a table entry.
    expect(providerMarkForProgram("constructor")).toBeNull()
  })
})

describe("providerMarkForProvider", () => {
  it("matches the program the provider config names, not the provider's own name", () => {
    const configured = { work: profile("claude") }
    expect(providerMarkForProvider(configured, "work")).toBe("claude")
  })

  it("falls back to the robot for an older server, an absent provider or an unknown program", () => {
    expect(providerMarkForProvider(undefined, "work")).toBeNull()
    expect(providerMarkForProvider({ work: profile("claude") }, "other")).toBeNull()
    expect(providerMarkForProvider({ work: profile("aider") }, "work")).toBeNull()
    expect(providerMarkForProvider({ work: profile("claude") }, undefined)).toBeNull()
  })
})

describe("providerMarkForTab", () => {
  it("lets a live tab's launched program win over the configured one", () => {
    const configured = { work: profile("codex") }
    const live = tab({ id: "t1", provider: "work", drop_paste: profile("claude") })
    expect(providerMarkForTab(configured, live)).toBe("claude")
  })

  it("uses the configured profile for a dormant tab", () => {
    const configured = { work: profile("codex") }
    expect(providerMarkForTab(configured, tab({ id: "t1", provider: "work" }))).toBe("codex")
  })

  it("uses the configured profile for a dormant tab the server sent as null", () => {
    const configured = { work: profile("codex") }
    expect(
      providerMarkForTab(
        configured,
        tab({ id: "t1", provider: "work", drop_paste: null }),
      ),
    ).toBe("codex")
  })

  it("leaves an unknown launched program on the robot even when config names a known one", () => {
    const configured = { work: profile("codex") }
    const live = tab({
      id: "t1",
      provider: "work",
      drop_paste: profile("mystery"),
    })
    expect(providerMarkForTab(configured, live)).toBeNull()
  })
})

describe("providerMarkForSession", () => {
  it("stands for the session-slot tab, wherever it sits in the strip", () => {
    const s = session({
      id: "s1",
      provider: "codex",
      slot_tab_id: "second",
      tabs: [
        tab({ id: "first", provider: "codex", order: 0 }),
        tab({
          id: "second",
          provider: "work",
          order: 1,
          drop_paste: profile("claude"),
        }),
      ],
    })
    expect(providerMarkForSession(undefined, s)).toBe("claude")
  })

  it("uses the configured profile of the slot tab's provider when it has no live process", () => {
    const s = session({
      id: "s1",
      provider: "work",
      slot_tab_id: "t1",
      tabs: [
        tab({
          id: "t1",
          provider: "work",
          has_live_process: false,
          drop_paste: null,
        }),
      ],
    })
    expect(providerMarkForSession({ work: profile("auggie") }, s)).toBe("auggie")
  })

  it("follows a promotion this client just performed before the session document catches up", () => {
    const s = session({
      id: "s1",
      provider: "codex",
      slot_tab_id: "old",
      tabs: [
        tab({ id: "old", provider: "codex", order: 0 }),
        tab({
          id: "new",
          provider: "work",
          order: 1,
          drop_paste: profile("claude"),
        }),
      ],
    })
    const configured = { codex: profile("codex") }
    expect(providerMarkForSession(configured, s)).toBe("codex")
    expect(
      providerMarkForSession(configured, s, {
        s1: { closedTabId: "old", promotedTabId: "new" },
      }),
    ).toBe("claude")
  })

  it("falls back to the session's own provider when no tab matches the slot", () => {
    const s = session({
      id: "s1",
      provider: "work",
      slot_tab_id: "gone",
      tabs: [tab({ id: "t1", provider: "codex" })],
    })
    expect(providerMarkForSession({ work: profile("claude") }, s)).toBe("claude")
  })

  it("leaves a session with an unknown program on the robot", () => {
    const s = session({ id: "s1", provider: "work", tabs: [] })
    expect(providerMarkForSession({ work: profile("aider") }, s)).toBeNull()
    expect(providerMarkForSession(undefined, s)).toBeNull()
  })
})

describe("providerMarkForShownTab", () => {
  it("shows the logo of the program the shown tab was launched with, not the one its provider runs now", () => {
    const configured = { work: profile("codex") }
    const s = session({ id: "s1", provider: "work" })
    const launched = tab({ id: "t1", provider: "work", drop_paste: profile("claude") })
    expect(providerMarkForShownTab(configured, s, launched)).toBe("claude")
  })

  it("falls back to the session's own mark with no shown tab", () => {
    const configured = { work: profile("codex") }
    const s = session({ id: "s1", provider: "work" })
    expect(providerMarkForShownTab(configured, s, undefined)).toBe("codex")
  })
})
