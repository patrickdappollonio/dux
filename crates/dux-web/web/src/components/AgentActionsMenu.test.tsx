// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"

import type { DuxState } from "@/lib/store"
import type { SessionView } from "@/lib/types"
import { stubCoarsePointer, type MatchMediaStub } from "@/test/matchMedia"

// The agent ⋯ menu: the gating of each entry, its shape (leading icon, the
// trailing ellipsis on an entry that opens a dialog) and where it routes.
let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    openPullRequests: vi.fn(),
    openStopAgent: vi.fn(),
    openRecreateWorkingCopy: vi.fn(),
  }
})

// The store touches localStorage at import time (pulled in transitively), so
// stub the browser globals BEFORE the module graph evaluates.
function installStubs() {
  const mem = new Map<string, string>()
  vi.stubGlobal("localStorage", {
    getItem: (k: string) => mem.get(k) ?? null,
    setItem: (k: string, v: string) => void mem.set(k, String(v)),
    removeItem: (k: string) => void mem.delete(k),
    clear: () => mem.clear(),
  })
  vi.stubGlobal(
    "fetch",
    vi.fn(() => Promise.reject(new Error("offline test"))),
  )
  // AgentActionsMenu calls useIsMobile() (the bar quick toggles are
  // mobile-scoped), whose subscription needs matchMedia; jsdom has none.
  // Same inert stub TerminalPane.test.tsx installs. matches:false = desktop,
  // which is what these desktop-menu tests want.
  vi.stubGlobal(
    "matchMedia",
    vi.fn((query: string) => ({
      matches: false,
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => false,
    })),
  )
}
installStubs()
const { AgentActionsMenu } = await import("./AgentActionsMenu")
const { useAgentChangeReason } = await import("@/hooks/use-agent-change-reason")
const { DropdownMenu, DropdownMenuContent, DropdownMenuTrigger } = await import(
  "@/components/ui/dropdown-menu"
)
const store = await import("@/lib/store")
const { agentRowKey, registerPaneCover, registerRowClaim, resetPaneCovers } = await import(
  "@/lib/paneCover"
)
const openPullRequests = vi.mocked(store.openPullRequests)
const openStopAgent = vi.mocked(store.openStopAgent)
const openRecreateWorkingCopy = vi.mocked(store.openRecreateWorkingCopy)

function makeSession(over: Partial<SessionView> & { id: string }): SessionView {
  return {
    workspace: {
      kind: "managed",
      project_id: "p1",
      branch_name: over.id,
      initial_branch: over.id,
      branch_provenance: "created",
      source_branch: "main",
      worktree_path: `/tmp/${over.id}`,
    },
    title: over.id,
    provider: "claude",
    status: "active",
    auto_reopen_enabled: false,
    tabs: [],
    has_output: false,
    working: false,
    typing: false,
    needs_attention: false,
    slot_tab_id: over.id,
    created_at: "2026-07-17T12:00:00Z",
    updated_at: "2026-07-17T12:00:00Z",
    ...over,
  } as SessionView
}

function seed(session: SessionView, ghAvailable: boolean) {
  mockState = {
    bootstrap: {
      gh_available: ghAvailable,
      available_providers: ["claude"],
      agent_tabs_max: 20,
    },
    spine: { projects: [], sessions: [session] },
    createTabInFlight: [],
  } as unknown as DuxState
}

function AgentMenuUnderTest({ session }: { session: SessionView }) {
  return <AgentActionsMenu session={session} changeReason={useAgentChangeReason(session)} />
}

function openMenu(session: SessionView) {
  render(
    <DropdownMenu>
      <DropdownMenuTrigger>open</DropdownMenuTrigger>
      <DropdownMenuContent>
        <AgentMenuUnderTest session={session} />
      </DropdownMenuContent>
    </DropdownMenu>,
  )
  fireEvent.click(screen.getByText("open"))
  return screen.findByRole("menu")
}

const prAuto = {
  number: 12,
  state: "open" as const,
  title: "Add a thing",
  url: "https://github.com/o/r/pull/12",
  overridden: false,
}
const prPinned = {
  ...prAuto,
  overridden: true,
  attached: true,
  host: "github.com",
  owner_repo: "o/r",
}

beforeEach(() => {
  installStubs()
  openPullRequests.mockClear()
  openStopAgent.mockClear()
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe("AgentActionsMenu while the agent is active on another device", () => {
  // Ownership reaches the menu two ways: a MOUNTED TerminalPane's live
  // verdict in the `ptyOwnership` ledger, and the server-published
  // `input_owner` field on the spine's tabs (compared against this client's
  // own PTY-socket ids), which needs NO pane mounted at all. While any of the
  // agent's tab PTYs is input-owned by another connection, the entries that
  // MUTATE the agent disable; read-only entries (info, project submenu,
  // editor, terminals) stay usable.
  const disabledLabels = [
    "New agent tab…",
    "Force recreate agent…",
    "Enable agent auto-reopen",
    "Rename agent…",
    "Change agent provider…",
    "Delete agent…",
    "New terminal tab in the worktree",
    "Rerun startup command",
  ]
  const enabledLabels = [
    "Project…",
    "Fork agent…",
    "Pull requests…",
    "Agent info…",
    "Configure startup command…",
    "Configure environment variables…",
    "Startup command logs…",
    "Open editor in new tab",
    "Copy local path",
  ]

  function itemFor(label: string | RegExp): Element {
    const el = screen.getByText(label).closest('[role="menuitem"]')
    if (!el) throw new Error(`no menuitem for ${label}`)
    return el
  }

  it("disables the mutating entries and keeps the read-only ones enabled", async () => {
    const session = makeSession({ id: "s1", pr: prPinned })
    seed(session, true)
    ;(mockState as unknown as { ptyOwnership: Record<string, string> }).ptyOwnership =
      { s1: "elsewhere" }
    await openMenu(session)
    for (const label of disabledLabels) {
      expect(
        itemFor(label).getAttribute("aria-disabled"),
        `expected disabled: ${label}`,
      ).toBe("true")
    }
    for (const label of enabledLabels) {
      expect(
        itemFor(label).getAttribute("aria-disabled"),
        `expected enabled: ${label}`,
      ).not.toBe("true")
    }
    // The reason is stated inline (disabled items are pointer-events-none, so
    // a hover tooltip could never fire, and touch has no hover at all). A
    // device that does not drive the row is not shown that the agent has
    // terminals, so the note does not send it to one.
    expect(
      screen.getByText(/active on another device/i).textContent,
    ).not.toMatch(/terminal/i)
  })

  it("keeps every entry enabled and shows no hint when nothing is owned elsewhere", async () => {
    const session = makeSession({ id: "s1", pr: prPinned })
    seed(session, true)
    ;(mockState as unknown as { ptyOwnership: Record<string, string> }).ptyOwnership =
      {}
    await openMenu(session)
    for (const label of [...disabledLabels, ...enabledLabels]) {
      expect(
        itemFor(label).getAttribute("aria-disabled"),
        `expected enabled: ${label}`,
      ).not.toBe("true")
    }
    expect(screen.queryByText(/active on another device/i)).toBeNull()
  })

  it("disables from the server-published input_owner alone, with no pane mounted", async () => {
    // The hub/sidebar row case: this client never attached to the agent, so
    // the ledger is empty and there are no own connection ids; the spine's
    // `input_owner` is the only signal, and it must be enough.
    const session = makeSession({
      id: "s1",
      pr: prPinned,
      tabs: [
        { id: "s1", provider: "claude", order: 0, input_owner: "42" },
      ] as unknown as SessionView["tabs"],
    })
    seed(session, true)
    await openMenu(session)
    expect(itemFor("Delete agent…").getAttribute("aria-disabled")).toBe("true")
    expect(itemFor("Rename agent…").getAttribute("aria-disabled")).toBe("true")
    expect(screen.getByText(/active on another device/i)).toBeTruthy()
  })

  it("stays enabled when the published owner is one of this client's own connections", async () => {
    const session = makeSession({
      id: "s1",
      pr: prPinned,
      tabs: [
        { id: "s1", provider: "claude", order: 0, input_owner: "42" },
      ] as unknown as SessionView["tabs"],
    })
    seed(session, true)
    ;(mockState as unknown as { ownPtyConnIds: Record<string, true> }).ownPtyConnIds =
      { "42": true }
    await openMenu(session)
    expect(itemFor("Delete agent…").getAttribute("aria-disabled")).not.toBe(
      "true",
    )
    expect(screen.queryByText(/active on another device/i)).toBeNull()
  })

  it("reads ownership through the agent's EXTRA tab ids too, not just the session slot", async () => {
    const session = makeSession({
      id: "s1",
      pr: prPinned,
      tabs: [
        { id: "s1", provider: "claude", order: 0 },
        { id: "tab-2", provider: "claude", order: 1 },
      ] as unknown as SessionView["tabs"],
    })
    seed(session, true)
    ;(mockState as unknown as { ptyOwnership: Record<string, string> }).ptyOwnership =
      { "tab-2": "elsewhere" }
    await openMenu(session)
    expect(itemFor("Delete agent…").getAttribute("aria-disabled")).toBe("true")
  })

  // A stopped agent whose terminal runs: its row's driver is named on the
  // terminal alone, and the spine names it until the server's list refreshes.
  describe("with a pane of the row mounted", () => {
    const row = agentRowKey("s1")
    const mutating = ["New agent tab…", "Rename agent…", "Delete agent…", "New terminal tab in the worktree"]
    function seedStoppedWithTerminal() {
      const session = makeSession({ id: "s1", status: "detached" })
      seed(session, true)
      ;(mockState as unknown as { spine: { terminals: unknown[] } }).spine.terminals = [
        { id: "t1", owner: { kind: "session", session_id: "s1" }, input_owner: "42" },
      ]
      return session
    }
    afterEach(() => resetPaneCovers())

    it("answers from the pane over the spine, and turns at once on a take-over pressed here", async () => {
      const session = seedStoppedWithTerminal()
      registerPaneCover("t1", "card", { row, driver: "other" })
      await openMenu(session)
      for (const label of mutating) {
        expect(itemFor(label).getAttribute("aria-disabled"), label).toBe("true")
      }
      cleanup()
      registerRowClaim(row, "t1")
      registerPaneCover("t1", "spinner", { row, driver: "this" })
      await openMenu(session)
      for (const label of mutating) {
        expect(itemFor(label).getAttribute("aria-disabled"), label).not.toBe("true")
      }
      expect(screen.queryByText(/active on another device/i)).toBeNull()
    })

    it("gates every entry under the card of a row nobody drives, and says so", async () => {
      const session = seedStoppedWithTerminal()
      registerPaneCover("t1", "card", { row, driver: "nobody" })
      await openMenu(session)
      for (const label of mutating) {
        expect(itemFor(label).getAttribute("aria-disabled"), label).toBe("true")
      }
      expect(screen.getByText(/Nobody is driving this agent/)).toBeTruthy()
      expect(screen.queryByText(/active on another device/i)).toBeNull()
    })

    it("gates every entry while the row's only pane is still waiting to hear who drives", async () => {
      const session = seedStoppedWithTerminal()
      ;(mockState as unknown as { spine: { terminals: { input_owner?: string }[] } }).spine.terminals[0].input_owner = undefined
      registerPaneCover("t1", "spinner", { row, driver: "pending" })
      await openMenu(session)
      for (const label of mutating) {
        expect(itemFor(label).getAttribute("aria-disabled"), label).toBe("true")
      }
      expect(screen.getByText(/still connecting to this agent/)).toBeTruthy()
    })

    it("gates every entry while the pane that drove the row here is reconnecting", async () => {
      const session = seedStoppedWithTerminal()
      registerPaneCover("t1", "spinner", { row, driver: "reconnecting" })
      await openMenu(session)
      for (const label of mutating) {
        expect(itemFor(label).getAttribute("aria-disabled"), label).toBe("true")
      }
      expect(screen.getByText(/reconnecting to this agent/)).toBeTruthy()
    })
  })
})

describe("AgentActionsMenu contents and tab availability", () => {
  const desktopWidth = window.innerWidth
  let media: MatchMediaStub | null = null

  afterEach(() => {
    media?.restore()
    media = null
    Object.defineProperty(window, "innerWidth", {
      value: desktopWidth,
      configurable: true,
    })
  })

  it("carries no view toggles, changed-file row or input group", async () => {
    // All of them belong to `PaneMenu`, which renders this body as its agent
    // group and adds them once, around it. This menu is the AGENT's actions
    // wherever it is opened from, and a row menu carrying the terminal
    // screen's chrome toggles was how it stopped being that.
    const session = makeSession({ id: "s1" })
    seed(session, true)
    Object.defineProperty(window, "innerWidth", {
      value: 500,
      configurable: true,
    })
    media = stubCoarsePointer()

    await openMenu(session)
    expect(screen.queryByText("Hide terminal keys")).toBeNull()
    expect(screen.queryByText(/^Changes/)).toBeNull()
    // The INPUT group's label, which the wrapper prints and this body must
    // not: one group per menu, and this is not the menu.
    expect(screen.queryByText("Input")).toBeNull()
  })

  it("keeps the new-tab submenu disabled at the configured tab cap", async () => {
    const session = makeSession({
      id: "s1",
      tabs: [
        { id: "s1", provider: "claude", order: 0 },
      ] as unknown as SessionView["tabs"],
    })
    seed(session, true)
    ;(
      mockState.bootstrap as NonNullable<DuxState["bootstrap"]>
    ).agent_tabs_max = 1

    await openMenu(session)
    const trigger = screen
      .getByText("New agent tab…")
      .closest('[role="menuitem"]')
    expect(trigger?.getAttribute("aria-disabled")).toBe("true")
    // It says why in the words the tab strip's `+` uses, beneath the item.
    const why = document.getElementById(trigger?.getAttribute("aria-describedby") ?? "")
    expect(why?.textContent).toBe("Tab limit reached (1)")
    expect(trigger?.nextElementSibling?.contains(why ?? null)).toBe(true)
    expect(
      screen
        .getByText("Rename agent…")
        .closest('[role="menuitem"]')
        ?.getAttribute("aria-disabled"),
    ).not.toBe("true")
  })

  it("says Adding… beneath the new-tab submenu while a tab is being added", async () => {
    const session = makeSession({ id: "s1" })
    seed(session, true)
    mockState = { ...mockState, createTabInFlight: ["s1"] } as unknown as DuxState

    await openMenu(session)
    const trigger = screen.getByText("New agent tab…").closest('[role="menuitem"]')
    expect(trigger?.getAttribute("aria-disabled")).toBe("true")
    expect(
      document.getElementById(trigger?.getAttribute("aria-describedby") ?? "")?.textContent,
    ).toBe("Adding…")
  })

  it("leaves a free new-tab submenu with no reason", async () => {
    const session = makeSession({ id: "s1" })
    seed(session, true)
    await openMenu(session)
    const trigger = screen.getByText("New agent tab…").closest('[role="menuitem"]')
    expect(trigger?.hasAttribute("aria-describedby")).toBe(false)
  })
})

function makeStandaloneSession(id: string): SessionView {
  return {
    ...makeSession({ id }),
    workspace: {
      kind: "folder",
      folder_path: `/home/someone/${id}`,
      folder_label: `~/${id}`,
      repo_status: "no_repo",
      quiet_reason: "This folder has no git repository.",
    },
  }
}

describe("AgentActionsMenu for a standalone agent", () => {
  // ABSENT, not disabled. A disabled row is a promise that the thing exists and
  // is unavailable right now; these features do not exist for this kind of
  // agent at all, and never will, so there is nothing for a user to wait for.
  it("offers no branch-identity entries at all", async () => {
    const session = makeStandaloneSession("sa1")
    seed(session, true)
    await openMenu(session)
    for (const absent of [
      /Fork agent/,
      /Pull requests/,
      /Configure startup command/,
      /Rerun startup command/,
    ]) {
      expect(screen.queryByText(absent)).toBeNull()
    }
  })

  // The features that never needed git keep working: the agent still runs, is
  // still renamed, still retargets its provider, and still gets deleted.
  it("keeps every entry that was never about a branch", async () => {
    const session = makeStandaloneSession("sa1")
    seed(session, true)
    await openMenu(session)
    for (const present of [
      "Rename agent…",
      "Change agent provider…",
      "Agent info…",
      "New terminal tab in the folder",
    ]) {
      expect(screen.getByText(present)).toBeTruthy()
    }
  })
})

// A group that is absent for one kind of agent must take its separator with
// it, or the menu draws two rules with nothing between them.
describe("AgentActionsMenu separators", () => {
  function rows(): string[] {
    return Array.from(
      document.querySelectorAll('[role="menuitem"], [role="separator"]'),
    ).map((el) => el.getAttribute("role") ?? "")
  }

  for (const [kind, build] of [
    ["a managed agent", () => makeSession({ id: "s1" })],
    ["a standalone agent", () => makeStandaloneSession("sa1")],
  ] as const) {
    it(`never puts two separators together, nor one at either end, for ${kind}`, async () => {
      const session = build()
      seed(session, true)
      await openMenu(session)
      const seen = rows()
      expect(seen.length).toBeGreaterThan(0)
      expect(seen[0]).not.toBe("separator")
      expect(seen.at(-1)).not.toBe("separator")
      for (let i = 1; i < seen.length; i += 1) {
        expect(
          seen[i] === "separator" && seen[i - 1] === "separator",
          `separators at ${i - 1} and ${i}`,
        ).toBe(false)
      }
    })
  }
})

describe("AgentActionsMenu terminal entry names where the shell opens", () => {
  it("says the worktree for a managed agent and the folder for a standalone one", async () => {
    seed(makeSession({ id: "s1" }), false)
    await openMenu(makeSession({ id: "s1" }))
    expect(screen.getByText("New terminal tab in the worktree")).toBeTruthy()
    // A standalone agent has no worktree at all, so promising one here would
    // be a label about something that does not exist.
    expect(screen.queryByText(/New terminal tab in the folder/)).toBeNull()
    cleanup()

    const standalone = makeStandaloneSession("sa1")
    seed(standalone, false)
    await openMenu(standalone)
    expect(screen.getByText("New terminal tab in the folder")).toBeTruthy()
    expect(screen.queryByText(/worktree/)).toBeNull()
  })

  // The label is longer than the one it replaced, and this menu is the phone's
  // too (the pane flap and the mobile row both render it). Nothing between the
  // text and the menu item may clip it: the popup caps its own width and lets
  // an item wrap, so a stray truncate/nowrap class is what would hide the half
  // of the label that carries the location.
  it("lets the label wrap rather than clipping it on a narrow screen", async () => {
    const session = makeSession({ id: "s1" })
    seed(session, false)
    await openMenu(session)
    const text = screen.getByText("New terminal tab in the worktree")
    const item = text.closest('[role="menuitem"]')
    expect(item).toBeTruthy()
    for (
      let node: Element | null = text;
      node && node !== item?.parentElement;
      node = node.parentElement
    ) {
      expect(node.className).not.toMatch(
        /truncate|text-ellipsis|whitespace-nowrap|line-clamp/,
      )
    }
  })
})

describe("AgentActionsMenu pull-request entry", () => {
  // One entry for everything about pull requests, with or without gh: the
  // dialog behind it says when attaching needs a signed-in gh, and hiding or
  // detaching never talks to GitHub, so a pull request never outlives the way
  // to remove it.
  it("offers Pull requests… with or without gh, with icon and trailing ellipsis, routed to the store", async () => {
    for (const gh of [true, false]) {
      const session = makeSession({ id: "s1", pr: prPinned })
      seed(session, gh)
      await openMenu(session)
      const item = screen.getByText("Pull requests…").closest('[role="menuitem"]')
      expect(item).toBeTruthy()
      expect(item!.querySelector("svg")).toBeTruthy()
      expect(screen.queryByText(/Attach pull request/)).toBeNull()
      expect(screen.queryByText(/Detach pull request/)).toBeNull()
      fireEvent.click(screen.getByText("Pull requests…"))
      expect(openPullRequests).toHaveBeenLastCalledWith("s1")
      cleanup()
    }
  })
})

// Detaching asks the agent's processes to shut down and leaves the agent in the
// list. What is pinned here is the GATING (a live process, over every tab, not
// the first alone), the shape (leading icon, trailing ellipsis, neutral colour)
// and that it only ever opens the confirmation.
describe("AgentActionsMenu detach entry", () => {
  function liveTab(id: string) {
    return {
      id,
      provider: "claude",
      order: 0,
      has_live_process: true,
    } as unknown as SessionView["tabs"][number]
  }

  function dormantTab(id: string) {
    return {
      id,
      provider: "claude",
      order: 0,
      has_live_process: false,
    } as unknown as SessionView["tabs"][number]
  }

  it("is absent, not disabled, when nothing is running", async () => {
    const session = makeSession({ id: "s1", tabs: [dormantTab("s1")] })
    seed(session, true)
    await openMenu(session)
    expect(screen.queryByText("Detach agent…")).toBeNull()
  })

  it("appears when any tab is running, not only the first", async () => {
    const session = makeSession({
      id: "s1",
      tabs: [dormantTab("s1"), liveTab("b2")],
    })
    seed(session, true)
    await openMenu(session)
    expect(screen.getByText("Detach agent…")).toBeTruthy()
  })

  it("carries an icon, a trailing ellipsis, and no destructive colour", async () => {
    const session = makeSession({ id: "s1", tabs: [liveTab("s1")] })
    seed(session, true)
    await openMenu(session)
    const item = screen.getByText("Detach agent…").closest('[role="menuitem"]')
    expect(item).toBeTruthy()
    expect(item!.querySelector("svg")).toBeTruthy()
    expect(item!.textContent?.endsWith("…")).toBe(true)
    // The ellipsis and the dialog are the danger signal; only Delete is red.
    expect(item!.getAttribute("data-variant")).not.toBe("destructive")
  })

  it("opens the confirmation and never acts on the click itself", async () => {
    const session = makeSession({ id: "s1", tabs: [liveTab("s1")] })
    seed(session, true)
    await openMenu(session)
    fireEvent.click(screen.getByText("Detach agent…"))
    expect(openStopAgent).toHaveBeenCalledWith("s1")
  })

  it("is disabled while the agent is driven from another device", async () => {
    const session = makeSession({
      id: "s1",
      tabs: [
        { ...liveTab("s1"), input_owner: "42" } as unknown as SessionView["tabs"][number],
      ],
    })
    seed(session, true)
    await openMenu(session)
    const item = screen.getByText("Detach agent…").closest('[role="menuitem"]')
    expect(item!.getAttribute("aria-disabled")).toBe("true")
  })
})

// The way out of a working copy the agent deleted from under itself. The gating
// is the point: the entry exists ONLY in that state, because it is the way out
// of it, and never for a standalone agent, whose folder is the user's.
describe("AgentActionsMenu recreate-working-copy entry", () => {
  beforeEach(() => {
    openRecreateWorkingCopy.mockClear()
  })
  afterEach(cleanup)

  function missingCopy(id: string): SessionView {
    const session = makeSession({ id })
    return {
      ...session,
      workspace: {
        ...session.workspace,
        worktree_missing: true,
        worktree_label: `~/worktrees/${id}`,
        quiet_reason: "The working copy no longer exists on disk.",
      },
    } as SessionView
  }

  it("is absent while the working copy is there", async () => {
    const session = makeSession({ id: "s1" })
    seed(session, true)
    await openMenu(session)
    expect(screen.queryByText("Recreate working copy…")).toBeNull()
  })

  it("appears once the working copy is gone", async () => {
    const session = missingCopy("s1")
    seed(session, true)
    await openMenu(session)
    expect(screen.getByText("Recreate working copy…")).toBeTruthy()
  })

  it("carries an icon, a trailing ellipsis, and no destructive colour", async () => {
    const session = missingCopy("s1")
    seed(session, true)
    await openMenu(session)
    const item = screen
      .getByText("Recreate working copy…")
      .closest('[role="menuitem"]')
    expect(item).toBeTruthy()
    expect(item!.querySelector("svg")).toBeTruthy()
    expect(item!.textContent?.endsWith("…")).toBe(true)
    // The ellipsis and the dialog are the danger signal; only Delete is red.
    expect(item!.getAttribute("data-variant")).not.toBe("destructive")
  })

  it("opens the dialog and never acts on the click", async () => {
    const session = missingCopy("s1")
    seed(session, true)
    await openMenu(session)
    fireEvent.click(screen.getByText("Recreate working copy…"))
    expect(openRecreateWorkingCopy).toHaveBeenCalledWith("s1")
  })

  // dux never creates, moves or removes a standalone agent's folder, so there
  // is no recreate to offer however gone that folder is.
  it("is absent for a standalone agent", async () => {
    const base = makeSession({ id: "sa1" })
    const session = {
      ...base,
      workspace: {
        kind: "folder",
        folder_path: "/home/someone/notes",
        folder_label: "~/notes",
        repo_status: "missing",
        quiet_reason: "The folder no longer exists on disk.",
      },
    } as SessionView
    seed(session, true)
    await openMenu(session)
    expect(screen.queryByText("Recreate working copy…")).toBeNull()
  })
})

describe("AgentActionsMenu provider marks", () => {
  it("draws each non-default provider's tool mark in the New agent tab submenu", async () => {
    const session = makeSession({ id: "s1" })
    seed(session, true)
    ;(mockState.bootstrap as NonNullable<DuxState["bootstrap"]>).available_providers = [
      "claude",
      "codex",
    ]
    ;(mockState.bootstrap as NonNullable<DuxState["bootstrap"]>).provider_drop_paste = {
      claude: { form: "bare", command_name: "claude" },
      codex: { form: "bare", command_name: "codex" },
    }
    await openMenu(session)
    fireEvent.click(screen.getByText("New agent tab…"))
    const item = screen.getByText("codex").closest('[role="menuitem"]')
    expect(item).toBeTruthy()
    expect(item!.querySelector('[data-provider-mark="codex"]')).toBeTruthy()
    expect(item!.querySelector('[data-provider-mark="robot"]')).toBeNull()
  })
})
