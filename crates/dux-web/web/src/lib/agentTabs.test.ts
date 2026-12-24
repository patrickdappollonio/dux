import { describe, expect, it } from "vitest"

import { chip } from "./prose"

import {
  agentTabSocketGone,
  ONLY_TAB_CLOSE_REFUSAL,
  closeDetachesAgent,
  closeTabConsequences,
  slotSuccessorLabel,
  tabAfterClose,
  defaultProviderForSession,
  dormantTabNeedsCard,
  slotTabEndedInView,
  isFirstTab,
  isSlotTabTarget,
  resolveFocusedTab,
  shouldRefireFocusPut,
  shouldShowTabStrip,
  slotTabIdOf,
  slotTabTargetId,
  agentTabNames,
  tabLabels,
  tabProseLabel,
} from "./agentTabs"
import { branchDriftOf } from "@/lib/agentWorkspace"
import type { Spine } from "./workspaceApi"
import type { SelectedTarget } from "./store"
import type { AgentTabView, SessionView } from "./types"

// A minimal AgentTabView for the pure helpers (only `provider` matters here).
function tab(provider: string): AgentTabView {
  return {
    id: `${provider}-id`,
    provider,
    order: 0,
    working: false,
    has_output: false,
    has_live_process: true,
  }
}

function agentTarget(sessionId: string, tabId: string): SelectedTarget {
  return { kind: "agent", sessionId, tabId }
}

function extraTab(id: string, live: boolean): AgentTabView {
  return { ...tab("codex"), id, has_live_process: live }
}

// SHARED VECTORS with dux-core `agent_tabs.rs` `branch_drifted`: these cases are
// mirrored there. A change to the drift rule in one language that is not mirrored
// fails a test on the other side.
describe("branchDriftOf", () => {
  it("flags drift when the current branch differs from the original", () => {
    expect(
      branchDriftOf({
        kind: "managed" as const,
        project_id: "",
        branch_name: "agent-tabs",
        initial_branch: "server-mode",
        branch_provenance: "created" as const,
        source_branch: "",
        worktree_path: "",
      }),
    ).toEqual({ drifted: true, initial: "server-mode" })
  })

  it("does not flag drift when current matches the original", () => {
    expect(
      branchDriftOf({
        kind: "managed" as const,
        project_id: "",
        branch_name: "server-mode",
        initial_branch: "server-mode",
        branch_provenance: "created" as const,
        source_branch: "",
        worktree_path: "",
      }),
    ).toEqual({ drifted: false, initial: "server-mode" })
  })

  it("does not flag drift when the original branch is missing (older server)", () => {
    expect(
      branchDriftOf({
        kind: "managed" as const,
        project_id: "",
        branch_name: "server-mode",
        initial_branch: "",
        branch_provenance: "created" as const,
        source_branch: "",
        worktree_path: "",
      }),
    ).toEqual({ drifted: false, initial: "" })
  })
})

describe("shouldShowTabStrip", () => {
  it("is false for zero or one tab, true for two or more", () => {
    expect(shouldShowTabStrip([])).toBe(false)
    expect(shouldShowTabStrip([tab("claude")])).toBe(false)
    expect(shouldShowTabStrip([tab("claude"), tab("codex")])).toBe(true)
    expect(shouldShowTabStrip([tab("a"), tab("b"), tab("c")])).toBe(true)
  })

  it("honors the always-show preference for zero or one tab, but does not affect two or more", () => {
    expect(shouldShowTabStrip([], true)).toBe(true)
    expect(shouldShowTabStrip([tab("claude")], true)).toBe(true)
    expect(shouldShowTabStrip([tab("claude")], false)).toBe(false)
    expect(shouldShowTabStrip([tab("claude"), tab("codex")], false)).toBe(true)
  })
})

describe("isFirstTab", () => {
  // Slot-ness is whatever the server published on `slot_tab_id`, never a
  // comparison against the session id. Today the server publishes the session
  // id, which the first case pins; the second pins that the helper reads the
  // FIELD by making the two disagree.
  it("is true only for the tab the session names as its slot tab", () => {
    const s = sessionWithTabs("s1", [], null)
    expect(isFirstTab(s, "s1")).toBe(true)
    expect(isFirstTab(s, "tab-1")).toBe(false)

    const moved = { ...s, slot_tab_id: "tab-1" }
    expect(isFirstTab(moved, "tab-1")).toBe(true)
    expect(isFirstTab(moved, "s1")).toBe(false)
  })
})

describe("isSlotTabTarget", () => {
  // The id-only twin, for the URL grammar and the PTY socket URL choice, which
  // hold two ids and no session record. It carries the rule rather than the
  // answer, so it is pinned separately from `isFirstTab`.
  it("falls back to the session id as a placeholder when no slot id is known", () => {
    expect(slotTabTargetId("s1")).toBe("s1")
    expect(isSlotTabTarget("s1", "s1")).toBe(true)
    expect(isSlotTabTarget("s1", "tab-1")).toBe(false)
  })

  // The real slot tab carries a GENERATED id, so a caller that knows it must
  // pass it: without it the helper calls the slot tab an extra tab, which arms
  // an extra tab's socket-retry guard over the one socket that must reconnect
  // forever.
  it("prefers the slot id the spine published over the placeholder", () => {
    expect(isSlotTabTarget("s1", "slot-abc", "slot-abc")).toBe(true)
    expect(isSlotTabTarget("s1", "s1", "slot-abc")).toBe(false)
    expect(isSlotTabTarget("s1", "tab-1", "slot-abc")).toBe(false)
  })
})

describe("dormantTabNeedsCard", () => {
  const withSlot = (slot: string) =>
    ({ id: "s1", slot_tab_id: slot }) as unknown as SessionView
  const slotSession = withSlot("s1")

  // The one-click rule. Selecting an agent is asking for the agent, so its own
  // first tab starts rather than showing a card and asking a second time.
  it("is false for a healthy dormant first tab, which selecting starts", () => {
    const sessionSlot = { ...extraTab("s1", false), id: "s1" }
    expect(
      dormantTabNeedsCard(agentTarget("s1", "s1"), slotSession, sessionSlot, []),
    ).toBe(false)
  })

  // An agent stopped with a terminal still running was stopped on purpose:
  // opening it shows the terminal and a Start, and only that press starts it.
  it("is true for a healthy dormant first tab while one of its terminals runs", () => {
    const sessionSlot = { ...extraTab("s1", false), id: "s1" }
    const target = agentTarget("s1", "s1")
    expect(
      dormantTabNeedsCard(target, slotSession, sessionSlot, [], undefined, null, true),
    ).toBe(true)
    expect(
      dormantTabNeedsCard(target, slotSession, sessionSlot, ["s1"], undefined, null, true),
    ).toBe(false)
  })

  // A first tab whose run ended cleanly while the user watched rests on the
  // idle screen: the user just quit it, so staying on the agent must not start
  // it again. A press (the started latch) or a live process takes it off.
  it("is true for a first tab whose run ended while it was on screen", () => {
    const sessionSlot = { ...extraTab("s1", false), id: "s1" }
    const target = agentTarget("s1", "s1")
    expect(
      dormantTabNeedsCard(target, slotSession, sessionSlot, [], undefined, "s1"),
    ).toBe(true)
    expect(
      dormantTabNeedsCard(target, slotSession, sessionSlot, ["s1"], undefined, "s1"),
    ).toBe(false)
    const live = { ...extraTab("s1", true), id: "s1" }
    expect(
      dormantTabNeedsCard(target, slotSession, live, [], undefined, "s1"),
    ).toBe(false)
  })

  // The loop-breaker: a first tab that tried and failed waits for a press,
  // instead of relaunching every time the user looks at it.
  it("is true for a first tab whose last run failed", () => {
    const failed = { ...extraTab("s1", false), id: "s1", last_run_failed: true }
    expect(
      dormantTabNeedsCard(agentTarget("s1", "s1"), slotSession, failed, []),
    ).toBe(true)
    // ...and a press retires it while the launch it asked for is in flight.
    expect(
      dormantTabNeedsCard(agentTarget("s1", "s1"), slotSession, failed, ["s1"]),
    ).toBe(false)
  })

  it("is false for a live first tab, failed last run or not", () => {
    const live = { ...extraTab("s1", true), id: "s1", last_run_failed: true }
    expect(
      dormantTabNeedsCard(agentTarget("s1", "s1"), slotSession, live, []),
    ).toBe(false)
  })

  // Extra tabs are unchanged: the user added them deliberately, so they wait.
  it("is true for any dormant extra tab until it has been started", () => {
    const dormant = extraTab("tab-1", false)
    expect(
      dormantTabNeedsCard(agentTarget("s1", "tab-1"), slotSession, dormant, []),
    ).toBe(true)
    expect(
      dormantTabNeedsCard(agentTarget("s1", "tab-1"), slotSession, dormant, [
        "tab-1",
      ]),
    ).toBe(false)
  })

  it("is false for an extra tab that has a live process", () => {
    expect(
      dormantTabNeedsCard(
        agentTarget("s1", "tab-1"),
        slotSession,
        extraTab("tab-1", true),
        [],
      ),
    ).toBe(false)
  })

  // Pins the DEFENSIVE branch. No caller can reach it (both derive the focused
  // tab from the session's own tab list); the test says which way it falls if
  // one ever does: show the card, launch nothing.
  it("is true for a dormant tab with no session to ask about slot-ness", () => {
    const sessionSlot = { ...extraTab("s1", false), id: "s1" }
    expect(
      dormantTabNeedsCard(agentTarget("s1", "s1"), undefined, sessionSlot, []),
    ).toBe(true)
  })

  // After a promotion the slot is a tab whose id is nothing like the session's,
  // so the one-click rule travels with the POINTER: the promoted tab gets the
  // first-tab treatment (start on selection, card only after a failed run) and
  // every sibling gets the extra-tab treatment.
  it("applies the first-tab rule to a promoted slot and the extra-tab rule to its siblings", () => {
    const promoted = withSlot("t2")
    const healthy = extraTab("t2", false)
    expect(
      dormantTabNeedsCard(agentTarget("s1", "t2"), promoted, healthy, []),
    ).toBe(false)
    const failed = { ...healthy, last_run_failed: true }
    expect(
      dormantTabNeedsCard(agentTarget("s1", "t2"), promoted, failed, []),
    ).toBe(true)
    expect(
      dormantTabNeedsCard(agentTarget("s1", "t2"), promoted, failed, ["t2"]),
    ).toBe(false)
    // A sibling waits for a press, whatever its id looks like.
    expect(
      dormantTabNeedsCard(
        agentTarget("s1", "t3"),
        promoted,
        extraTab("t3", false),
        [],
      ),
    ).toBe(true)
    expect(
      dormantTabNeedsCard(
        agentTarget("s1", "s1"),
        promoted,
        { ...extraTab("s1", false), id: "s1" },
        [],
      ),
    ).toBe(true)
  })

  // The promotion overlay knows the slot moved before the spine does. Without
  // it, the tab a close just promoted is judged an extra tab and covered with
  // the Start-session card, which the user never asked for and which stays up
  // until the spine lands.
  it("gives the first-tab rule to the tab an overlay says was just promoted", () => {
    const stale = withSlot("t1")
    const promoted = extraTab("t2", false)
    expect(
      dormantTabNeedsCard(agentTarget("s1", "t2"), stale, promoted, []),
    ).toBe(true)
    expect(
      dormantTabNeedsCard(agentTarget("s1", "t2"), stale, promoted, [], "t2"),
    ).toBe(false)
    // The tab the close destroyed does not get the rule, even while the stale
    // spine still calls it the slot.
    expect(
      dormantTabNeedsCard(
        agentTarget("s1", "t1"),
        stale,
        extraTab("t1", false),
        [],
        "t2",
      ),
    ).toBe(true)
  })

  it("is false for a terminal target or a missing focused tab", () => {
    const terminal: SelectedTarget = {
      kind: "terminal",
      terminalId: "t1",
      sessionId: "s1",
    }
    expect(
      dormantTabNeedsCard(terminal, slotSession, extraTab("tab-1", false), []),
    ).toBe(false)
    expect(
      dormantTabNeedsCard(agentTarget("s1", "tab-1"), slotSession, undefined, []),
    ).toBe(false)
    expect(
      dormantTabNeedsCard(null, slotSession, extraTab("tab-1", false), []),
    ).toBe(false)
  })
})

describe("agentTabSocketGone", () => {
  it("is false when the tab id is still present in the spine's tab list", () => {
    expect(
      agentTabSocketGone(
        [extraTab("tab-1", false), extraTab("tab-2", true)],
        "s1",
        "tab-1",
      ),
    ).toBe(false)
  })

  it("is true for any tab the spine no longer lists, the slot tab included", () => {
    // Closed elsewhere, and promoted away: a clean exit of the slot tab hands
    // the slot to the sibling and deletes the exited row.
    expect(agentTabSocketGone([extraTab("tab-2", true)], "s1", "tab-1")).toBe(true)
  })

  it("holds its verdict while the spine has said nothing about this session", () => {
    // Neither answer is evidence of a closed tab, and calling either one gone
    // would stop a healthy socket reconnecting.
    expect(agentTabSocketGone(undefined, "s1", "tab-1")).toBe(false)
    expect(agentTabSocketGone([], "s1", "tab-1")).toBe(false)
  })

  it("never calls the slot placeholder gone", () => {
    // The id-only layers address the slot tab by the session id, which stands
    // for whichever tab holds the slot and so can never leave the list.
    expect(agentTabSocketGone([extraTab("tab-2", true)], "s1", "s1")).toBe(false)
  })
})

function session(projectId: string, provider: string): SessionView {
  return {
    workspace: { kind: "managed", project_id: projectId },
    provider,
  } as unknown as SessionView
}

function spine(projects: { id: string; default_provider: string }[]): Spine {
  return {
    projects,
    sessions: [],
    sidebar: { groups: [] },
  } as unknown as Spine
}

describe("defaultProviderForSession", () => {
  it("resolves the owning project's default_provider", () => {
    const sp = spine([{ id: "p1", default_provider: "codex" }])
    expect(defaultProviderForSession(sp, session("p1", "claude"))).toBe("codex")
  })

  it("falls back to the session's own provider when the project is missing", () => {
    const sp = spine([{ id: "other", default_provider: "codex" }])
    expect(defaultProviderForSession(sp, session("p1", "claude"))).toBe("claude")
  })

  it("falls back to the session's own provider when spine is null", () => {
    expect(defaultProviderForSession(null, session("p1", "claude"))).toBe("claude")
  })
})

// SHARED VECTORS with dux-core `agent_tabs.rs` `tab_labels`: these cases are
// mirrored there so the disambiguation rule cannot drift between surfaces.
describe("tabLabels", () => {
  it("leaves distinct providers bare", () => {
    expect(tabLabels([tab("claude"), tab("codex")])).toEqual(["claude", "codex"])
  })

  it("numbers the 2nd+ occurrence of a repeated provider, in order", () => {
    expect(tabLabels([tab("claude"), tab("claude")])).toEqual([
      "claude",
      "claude 2",
    ])
  })

  it("disambiguates three-way and mixed duplicates independently per provider", () => {
    expect(
      tabLabels([
        tab("codex"),
        tab("claude"),
        tab("codex"),
        tab("codex"),
        tab("claude"),
      ]),
    ).toEqual(["codex", "claude", "codex 2", "codex 3", "claude 2"])
  })
})

// SHARED VECTORS with dux-core `agent_tabs.rs` `prose_tab_label`.
describe("tabProseLabel", () => {
  it("upper-cases the first character and keeps the disambiguating suffix", () => {
    const tabs = [
      { ...tab("codex"), id: "t1" },
      { ...tab("codex"), id: "t2" },
      { ...tab("opencode"), id: "t3" },
    ]
    expect(tabProseLabel(tabs, "t1")).toBe("Codex")
    expect(tabProseLabel(tabs, "t2")).toBe("Codex 2")
    expect(tabProseLabel(tabs, "t3")).toBe("Opencode")
  })

  it("is undefined for a tab the session does not have", () => {
    expect(tabProseLabel([{ ...tab("codex"), id: "t1" }], "nope")).toBeUndefined()
  })

  it("numbers over the closing tabs too, and names a closing tab", () => {
    const tabs = [{ ...tab("codex"), id: "t2", created_at_ms: 2 }]
    const closing = [
      { id: "t1", provider: "codex", label: "codex", created_at_ms: 1, open_tabs_before: 0 },
    ]
    expect(tabProseLabel(tabs, "t2", closing)).toBe("Codex 2")
    expect(tabProseLabel(tabs, "t1", closing)).toBe("Codex")
  })
})

describe("agentTabNames", () => {
  // Tabs A, B and C of one provider, made in that order.
  const open = (id: string, created: number): AgentTabView => ({
    ...tab("claude"),
    id,
    created_at_ms: created,
  })
  const closing = (id: string, created: number, label?: string) => ({
    id,
    provider: "claude",
    created_at_ms: created,
    open_tabs_before: 1,
    ...(label === undefined ? {} : { label }),
  })

  it("keeps an open tab's number while a tab made before it is closing", () => {
    expect(agentTabNames([open("a", 1), open("c", 3)], [closing("b", 2, "claude 2")])).toEqual({
      open: ["claude", "claude 3"],
      closing: ["claude 2"],
    })
  })

  it("names a closing tab by the label the server sends for it", () => {
    const names = agentTabNames([open("a", 1)], [closing("b", 2, "claude 2"), closing("c", 3, "claude 9")])
    expect(names.closing).toEqual(["claude 2", "claude 9"])
  })

  it("numbers a closing tab the server sends no label for by the same rule", () => {
    const names = agentTabNames([open("a", 1)], [closing("b", 2), closing("c", 3)])
    expect(names).toEqual({ open: ["claude"], closing: ["claude 2", "claude 3"] })
  })
})

// MIRROR of dux-core `agent_tabs.rs` `ONLY_TAB_CLOSE_REFUSAL`, pinned as a
// literal in both languages: the browser refuses this close in the words the
// server would have refused it in, so a reword on one side that is not mirrored
// fails here.
describe("ONLY_TAB_CLOSE_REFUSAL", () => {
  it("is the one core-owned sentence", () => {
    expect(ONLY_TAB_CLOSE_REFUSAL).toBe(
      "This is the agent's only tab, so closing it would leave the agent with no tab at all. Detach the agent instead to stop everything it is running, or add another tab first.",
    )
  })
})

describe("slotTabIdOf", () => {
  const session = { id: "s1", slot_tab_id: "t1" } as unknown as SessionView

  it("prefers a promotion this client performed over the spine", () => {
    expect(slotTabIdOf("s1", session, {})).toBe("t1")
    expect(
      slotTabIdOf("s1", session, {
        s1: { closedTabId: "t1", promotedTabId: "t2" },
      }),
    ).toBe("t2")
  })

  it("is undefined when neither the spine nor an overlay knows the session", () => {
    expect(slotTabIdOf("s9", undefined, {})).toBeUndefined()
  })
})

function sessionWithTabs(
  id: string,
  tabs: AgentTabView[],
  lastFocusedTab: string | null | undefined,
): SessionView {
  return {
    id,
    slot_tab_id: id,
    tabs,
    last_focused_tab: lastFocusedTab,
  } as unknown as SessionView
}

describe("resolveFocusedTab", () => {
  it("returns the session-slot tab when there is no remembered tab", () => {
    const s = sessionWithTabs("s1", [extraTab("t1", true)], null)
    expect(resolveFocusedTab(s)).toBe("s1")
  })

  it("returns the session-slot tab when the remembered value equals the session id", () => {
    const s = sessionWithTabs("s1", [extraTab("t1", true)], "s1")
    expect(resolveFocusedTab(s)).toBe("s1")
  })

  it("returns the session-slot tab when the remembered tab is no longer present", () => {
    const s = sessionWithTabs("s1", [extraTab("t1", true)], "gone")
    expect(resolveFocusedTab(s)).toBe("s1")
  })

  it("returns the remembered tab when it is a live extra tab of this session", () => {
    const s = sessionWithTabs(
      "s1",
      [extraTab("t1", true), extraTab("t2", true)],
      "t2",
    )
    expect(resolveFocusedTab(s)).toBe("t2")
  })

  it("returns the session-slot tab when last_focused_tab is undefined", () => {
    const s = sessionWithTabs("s1", [extraTab("t1", true)], undefined)
    expect(resolveFocusedTab(s)).toBe("s1")
  })
})

describe("shouldRefireFocusPut", () => {
  it("does not refire when the settled response matches the latest intent", () => {
    const latest = { generation: 2, tabId: "t2" }
    const settled = { generation: 2, tabId: "t2" }
    expect(shouldRefireFocusPut(latest, settled)).toBe(false)
  })

  it("does not refire a stale response whose value happens to already match the latest intent", () => {
    const latest = { generation: 3, tabId: "t2" }
    const settled = { generation: 2, tabId: "t2" }
    expect(shouldRefireFocusPut(latest, settled)).toBe(false)
  })

  it("refires when a stale response settles with a value different from the latest intent", () => {
    // A→B switch fired two PUTs; B's response settled first, A's settled
    // after with a different tab id; re-issue B so the server's last write
    // matches the user's last click regardless of response ordering.
    const latest = { generation: 2, tabId: "t2" }
    const settled = { generation: 1, tabId: "t1" }
    expect(shouldRefireFocusPut(latest, settled)).toBe(true)
  })
})

function sessionWithSlot(slotTabId: string, tabs: AgentTabView[]): SessionView {
  return { id: "s1", slot_tab_id: slotTabId, tabs } as unknown as SessionView
}

describe("closeTabConsequences", () => {
  it("names the provider's session and detaches when the closing tab is the last live one", () => {
    const only = extraTab("t1", true)
    const result = closeTabConsequences(sessionWithSlot("t1", [only]), only)
    // The provider is a name, so the web draws it as a chip.
    expect(result.sessionLabel).toEqual(["the ", chip("codex"), " session"])
    expect(result.willDetach).toBe(true)
  })

  it("does not detach while a live sibling keeps the agent running", () => {
    const closing = extraTab("t2", true)
    const session = sessionWithSlot("t1", [extraTab("t1", true), closing])
    expect(closeTabConsequences(session, closing).willDetach).toBe(false)
  })

  it("detaches on a dormant tab's close only when no sibling is live", () => {
    const dormant = extraTab("t2", false)
    const withLive = sessionWithSlot("t1", [extraTab("t1", true), dormant])
    const allDormant = sessionWithSlot("t1", [extraTab("t1", false), dormant])
    expect(closeTabConsequences(withLive, dormant).willDetach).toBe(false)
    expect(closeTabConsequences(allDormant, dormant).willDetach).toBe(true)
  })

  it("names the successor when the slot tab closes, and none when an extra tab does", () => {
    const slot = extraTab("t1", true)
    const extra = extraTab("t2", true)
    const session = sessionWithSlot("t1", [slot, extra])
    expect(closeTabConsequences(session, slot).successorLabel).toBe("Codex 2")
    expect(closeTabConsequences(session, extra).successorLabel).toBeUndefined()
  })

  it("falls back to the bare session wording when no tab is in hand", () => {
    const result = closeTabConsequences(undefined, undefined)
    expect(result.sessionLabel).toEqual(["the session"])
    expect(result.willDetach).toBe(true)
    expect(result.successorLabel).toBeUndefined()
  })
})

describe("closeDetachesAgent", () => {
  it("detaches when the closing tab is the only live one", () => {
    const only = extraTab("t1", true)
    expect(closeDetachesAgent(sessionWithSlot("t1", [only]), only)).toBe(true)
  })

  it("does not detach while a live sibling keeps the agent running", () => {
    const closing = extraTab("t2", true)
    const session = sessionWithSlot("t1", [extraTab("t1", true), closing])
    expect(closeDetachesAgent(session, closing)).toBe(false)
  })

  it("counts liveness, not tabs, when a dormant tab closes", () => {
    const dormant = extraTab("t2", false)
    expect(
      closeDetachesAgent(sessionWithSlot("t1", [extraTab("t1", true), dormant]), dormant),
    ).toBe(false)
    expect(
      closeDetachesAgent(
        sessionWithSlot("t1", [extraTab("t1", false), dormant]),
        dormant,
      ),
    ).toBe(true)
  })

  it("detaches when there is no session or tab to read", () => {
    expect(closeDetachesAgent(undefined, undefined)).toBe(true)
  })
})

describe("slotSuccessorLabel", () => {
  it("names the next tab in strip order when the slot tab closes", () => {
    const slot = extraTab("t1", true)
    const session = sessionWithSlot("t1", [slot, extraTab("t2", true)])
    expect(slotSuccessorLabel(session, slot)).toBe("Codex 2")
  })

  it("names the leftmost other tab when the slot tab sits in the middle", () => {
    const slot = extraTab("t2", true)
    const session = sessionWithSlot("t2", [extraTab("t1", true), slot, extraTab("t3", true)])
    expect(slotSuccessorLabel(session, slot)).toBe("Codex")
  })

  it("names the next tab as the strip numbers it while another tab is closing", () => {
    const slot = { ...extraTab("t2", true), created_at_ms: 2 }
    const session: SessionView = {
      ...sessionWithSlot("t2", [slot, { ...extraTab("t3", true), created_at_ms: 3 }]),
      closing_tabs: [
        { id: "t1", provider: "codex", label: "codex", created_at_ms: 1, open_tabs_before: 0 },
      ],
    }
    expect(slotSuccessorLabel(session, slot)).toBe("Codex 3")
  })

  it("names nobody when an extra tab closes", () => {
    const extra = extraTab("t2", true)
    const session = sessionWithSlot("t1", [extraTab("t1", true), extra])
    expect(slotSuccessorLabel(session, extra)).toBeUndefined()
  })

  it("names nobody when the slot tab is the only tab", () => {
    const only = extraTab("t1", true)
    expect(slotSuccessorLabel(sessionWithSlot("t1", [only]), only)).toBeUndefined()
  })

  it("names nobody when there is no session or tab to read", () => {
    expect(slotSuccessorLabel(undefined, undefined)).toBeUndefined()
  })
})

describe("slotTabEndedInView", () => {
  it("reports when the agent we were attached to stops", () => {
    expect(slotTabEndedInView(true, true, "detached", false)).toBe(true)
  })

  it("does not report a run that ended badly, whose diagnosis card replaces the pane", () => {
    expect(slotTabEndedInView(true, true, "detached", true)).toBe(false)
  })

  it("never reports for an extra tab, a pane that never came up, or a live agent", () => {
    expect(slotTabEndedInView(false, true, "detached", false)).toBe(false)
    expect(slotTabEndedInView(true, false, "detached", false)).toBe(false)
    expect(slotTabEndedInView(true, true, "active", false)).toBe(false)
    expect(slotTabEndedInView(true, true, undefined, false)).toBe(false)
  })
})

describe("tabAfterClose", () => {
  const strip = ["a", "b", "c"].map((id) => ({ ...tab("codex"), id }))

  it("lands on the tab to the right", () => {
    expect(tabAfterClose(strip, "a")).toBe("b")
    expect(tabAfterClose(strip, "b")).toBe("c")
  })

  it("lands on the tab to the left when the closed one was last", () => {
    expect(tabAfterClose(strip, "c")).toBe("b")
  })

  it("names nobody for the only tab or a tab that is not in the strip", () => {
    expect(tabAfterClose(strip.slice(0, 1), "a")).toBeUndefined()
    expect(tabAfterClose(strip, "z")).toBeUndefined()
  })
})

describe("tabLabels by creation order", () => {
  const made = (id: string, created: number): AgentTabView => ({
    ...tab("claude"),
    id,
    created_at_ms: created,
  })

  it("keeps a tab's number wherever it is dragged", () => {
    const a = made("a", 10)
    const b = made("b", 20)
    const c = made("c", 30)
    expect(tabLabels([a, b, c])).toEqual(["claude", "claude 2", "claude 3"])
    expect(tabLabels([c, a, b])).toEqual(["claude 3", "claude", "claude 2"])
  })

  it("falls back to the strip order for tabs with no creation time", () => {
    expect(tabLabels([tab("claude"), tab("claude")])).toEqual(["claude", "claude 2"])
  })
})
