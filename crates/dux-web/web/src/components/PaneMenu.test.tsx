// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { cleanup, fireEvent, render, screen } from "@testing-library/react"

import type { DuxState } from "@/lib/store"
import type { SessionView } from "@/lib/types"
import { stubCoarsePointer, type MatchMediaStub } from "@/test/matchMedia"
import { installBootStubsAndMatchMedia } from "@/test/bootStubs"

// THE PANE'S ONE MENU. What is pinned here is that it is ONE menu: the docked
// flap, the floating pill and the desktop pane header open the same body under
// the same name, so theater cannot be the state in which the agent's own
// actions disappear, the cluster's `⋯` cannot mean something else once it has
// flown across the screen, and a computer's pane header cannot drift into a
// smaller menu than the row beside it.

let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return { ...actual, useDux: () => mockState }
})

installBootStubsAndMatchMedia()
const { MobileActionFlap } = await import("./MobileActionFlap")
const { TheaterPill } = await import("./TheaterPill")
const { PaneMenu, PaneMenuBody, PANE_MENU_AGENT_LABEL } = await import(
  "./PaneMenu"
)
const { DropdownMenu, DropdownMenuContent, DropdownMenuTrigger } =
  await import("./ui/dropdown-menu")
const { registerPaneInputGroup, resetPaneInputGroups } = await import(
  "@/lib/paneInputGroup"
)
const { registerAttachCapability, resetAttachCapabilities } = await import(
  "@/lib/attachRegistry"
)

function session(): SessionView {
  return {
    id: "s1",
    slot_tab_id: "s1",
    provider: "claude",
    title: "s1",
    status: "active",
    auto_reopen_enabled: false,
    workspace: {
      kind: "managed",
      project_id: "p1",
      branch_name: "b",
      initial_branch: "b",
      branch_provenance: "created",
      source_branch: "main",
      worktree_path: "/w",
    },
    tabs: [{ id: "s1", provider: "claude", order: 0 }],
  } as unknown as SessionView
}

const target = { kind: "agent" as const, sessionId: "s1", tabId: "s1" }

function makeState(theater: boolean): DuxState {
  return {
    spine: {
      projects: [{ id: "p1", name: "dux" }],
      sessions: [session()],
      // Listed, so their Close… has a terminal to confirm.
      terminals: [
        { id: "t7", owner: { kind: "session", session_id: "s1" } },
        { id: "t9", owner: { kind: "standalone" } },
      ],
    },
    bootstrap: {
      title: "dux",
      agent_tabs_max: 4,
      available_providers: ["claude"],
      gh_available: false,
    },
    theater,
    createTabInFlight: [],
    changes: {
      sessionId: "s1",
      phase: "loaded",
      staged: [],
      unstaged: [{ path: "a" }],
    },
  } as unknown as DuxState
}

let media: MatchMediaStub | null = null
const desktopWidth = window.innerWidth

beforeEach(() => {
  installBootStubsAndMatchMedia()
  mockState = makeState(false)
  resetPaneInputGroups()
  resetAttachCapabilities()
})

afterEach(() => {
  cleanup()
  media?.restore()
  media = null
  Object.defineProperty(window, "innerWidth", {
    value: desktopWidth,
    configurable: true,
  })
  vi.unstubAllGlobals()
})

async function openFrom(el: Element) {
  fireEvent.click(el)
  await screen.findByRole("menu")
}

function labels() {
  return screen.getAllByRole("menuitem").map((item) => item.textContent)
}

describe("the phone's one pane menu", () => {
  it("carries the agent's own actions from the docked flap", async () => {
    render(<MobileActionFlap target={target} subject={{ kind: "agent", session: session() }} band="strip" />)
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    const items = labels()
    expect(items.some((t) => t?.includes("Rename agent…"))).toBe(true)
    expect(items.some((t) => t?.includes("Delete agent…"))).toBe(true)
    // NO "Changes ±N" ROW. The cluster this menu hangs off carries a real count
    // button, keyboard-reachable and labelled for a screen reader, and a second
    // copy of the number in the menu was two places for it to be printed.
    expect(items.some((t) => t?.startsWith("Changes"))).toBe(false)
    expect(
      screen.getByTestId("pane-changes-count").getAttribute("aria-label"),
    ).toBe("1 changed file")
    // The way to the app's own actions, named for the control it stands in for.
    expect(items.some((t) => t?.includes("Settings"))).toBe(true)
  })

  it("carries the same body from the floating pill, under the same name", async () => {
    mockState = makeState(true)
    render(
      <TheaterPill
        target={target}
        session={session()}
        variant="mobile"
        flight="floating"
      />,
    )
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    const items = labels()
    // The whole point of the merge: theater was the one state in which every
    // per-agent action was unreachable on a phone.
    expect(items.some((t) => t?.includes("Rename agent…"))).toBe(true)
    expect(items.some((t) => t?.includes("Delete agent…"))).toBe(true)
    expect(items.some((t) => t?.startsWith("Changes"))).toBe(false)
    expect(items.some((t) => t?.includes("Settings"))).toBe(true)
  })

  it("offers the way out of theater only while the mode is on", async () => {
    mockState = makeState(true)
    render(
      <TheaterPill
        target={target}
        session={session()}
        variant="mobile"
        flight="floating"
      />,
    )
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    expect(labels().some((t) => t?.includes("Leave theater mode"))).toBe(true)
    // And nothing for the top bar: theater mode is the one way to hide the
    // phone's chrome, and a second flow for the same intent is exactly what
    // this menu must not grow back.
    expect(labels().some((t) => t?.includes("top bar"))).toBe(false)

    cleanup()
    mockState = makeState(false)
    render(<MobileActionFlap target={target} subject={{ kind: "agent", session: session() }} band="strip" />)
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    expect(labels().some((t) => t?.includes("Leave theater mode"))).toBe(false)
  })

  // THE INPUT GROUP IS THE PANE'S ANSWER, not this menu's. Typing directly in
  // the terminal takes the whole bottom bar away, so this menu is the only
  // permanent home the virtual input's controls have; what is in it comes from
  // the mounted owner pane, which is the only thing that knows.
  it("carries the pane's INPUT group, at the top, from what the pane publishes", async () => {
    Object.defineProperty(window, "innerWidth", {
      value: 500,
      configurable: true,
    })
    media = stubCoarsePointer()
    registerPaneInputGroup("s1", { surfaceSwitch: true, keysToggle: false })
    registerAttachCapability("s1", vi.fn())
    render(<MobileActionFlap target={target} subject={{ kind: "agent", session: session() }} band="strip" />)
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    const items = labels()
    expect(items[0]).toContain("Attach a file…")
    expect(items[1]).toContain("Use virtual input")
    // The heading is above the agent's actions.
    const group = screen.getByText("Input")
    const rename = screen
      .getAllByRole("menuitem")
      .find((el) => el.textContent?.includes("Rename agent…"))!
    expect(
      group.compareDocumentPosition(rename) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy()
    // And nothing for the top bar: theater mode is the one way to hide the
    // phone's chrome, and a second flow for the same intent is exactly what
    // this menu must not grow back.
    expect(items.some((t) => t?.includes("top bar"))).toBe(false)
  })

  it("has no INPUT group at all when the pane publishes nothing", async () => {
    render(<MobileActionFlap target={target} subject={{ kind: "agent", session: session() }} band="strip" />)
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    expect(screen.queryByText("Input")).toBeNull()
    expect(labels().some((t) => t?.includes("Attach a file…"))).toBe(false)
    expect(labels().some((t) => t?.includes("Use virtual input"))).toBe(false)
  })
})

// A COMPANION TERMINAL'S PANE wears its agent's menu, because the header, the
// count and the PR chip around it are that agent's. It must keep its own
// verbs too: the sidebar row is exactly what a narrow window and theater take
// away.
describe("an agent's menu over one of its companion terminals", () => {
  const terminalPane = {
    kind: "terminal" as const,
    terminalId: "t7",
    owner: { kind: "session" as const, sessionId: "s1" },
  }

  it("carries the terminal's own verbs under a heading, below the agent's", async () => {
    render(
      <PaneMenu
        subject={{ kind: "agent", session: session() }}
        pane={terminalPane}
        appearance="header"
        settingsDrill={false}
      />,
    )
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    const items = labels()
    // The agent's, because this header is the agent's.
    expect(items.some((t) => t?.includes("Rename agent…"))).toBe(true)
    expect(items.some((t) => t?.includes("Delete agent…"))).toBe(true)
    // And the terminal's, which had nowhere else to be reached from.
    expect(items.some((t) => t?.includes("Close…"))).toBe(true)
    // Its editor entries are the agent's own: a session-owned terminal's editor
    // is its agent's, so listing both would show every editor entry twice.
    for (const entry of ["Open editor here", "Open editor in new tab"]) {
      expect(items.filter((t) => t?.includes(entry))).toHaveLength(1)
    }
    // Labelled, so Close… cannot read as one more agent action.
    const heading = screen.getByText("Terminal")
    const remove = screen
      .getAllByRole("menuitem")
      .find((el) => el.textContent?.includes("Delete agent…"))!
    // After the agent's actions: the agent body keeps the row order it has at
    // every other anchor, and the terminal's group is what is added.
    expect(
      remove.compareDocumentPosition(heading) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy()
  })

  // The agent's reason is said once, at the head of its actions, and the
  // terminal's Close… under them names that line.
  // Not under a card, which hides the terminal group altogether: while the pane
  // that drove the row here is reconnecting, nothing may be changed yet.
  it("ties the terminal's Close… to the agent's one reason while the row cannot be changed", async () => {
    const { agentRowKey, registerPaneCover, resetPaneCovers } = await import("@/lib/paneCover")
    registerPaneCover("s1", "none", { row: agentRowKey("s1"), driver: "reconnecting" })
    try {
      render(
        <PaneMenu
          subject={{ kind: "agent", session: session() }}
          pane={terminalPane}
          appearance="header"
          settingsDrill={false}
        />,
      )
      await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
      const lines = document.querySelectorAll('[data-slot="menu-reason"]')
      expect(lines).toHaveLength(1)
      const close = screen
        .getAllByRole("menuitem")
        .find((el) => el.textContent?.includes("Close…"))!
      expect(close.getAttribute("aria-disabled")).toBe("true")
      expect(close.getAttribute("aria-describedby")).toBe(lines[0]!.id)
    } finally {
      resetPaneCovers()
    }
  })

  // A closing dock terminal is listed only among the closing ones, and the
  // agent's menu still reaches the one thing left to do to it.
  it.each([
    [
      "the computer's pane header",
      (pane: typeof terminalPane) => (
        <PaneMenu
          subject={{ kind: "agent", session: session() }}
          pane={pane}
          appearance="header"
          settingsDrill={false}
        />
      ),
    ],
    [
      "the phone's flap",
      (pane: typeof terminalPane) => (
        <MobileActionFlap target={pane} subject={{ kind: "agent", session: session() }} band="strip" />
      ),
    ],
  ])("offers Force stop… over a closing dock terminal from %s", async (_anchor, anchor) => {
    const state = makeState(false)
    ;(state.spine as unknown as { closing_terminals: unknown[] }).closing_terminals = [
      {
        id: "t5",
        owner: { kind: "session", session_id: "s1" },
        label: "Terminal 5",
        sort_order: 0,
        created_at: "",
        updated_at: "",
        foreground_cmd: null,
      },
    ]
    mockState = state
    render(anchor({ ...terminalPane, terminalId: "t5" }))
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    expect(screen.getByText("Terminal")).toBeTruthy()
    expect(labels().some((t) => t?.includes("Force stop…"))).toBe(true)
  })

  // A terminal just created is on screen before the agents list names it, and
  // until then its group has no Close… to offer and its editor is the agent's.
  it("adds no empty Terminal group for a terminal the list does not name yet", async () => {
    render(
      <PaneMenu
        subject={{ kind: "agent", session: session() }}
        pane={{ ...terminalPane, terminalId: "t8" }}
        appearance="header"
        settingsDrill={false}
      />,
    )
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    expect(screen.queryByText("Terminal")).toBeNull()
    for (const entry of ["Open editor here", "Open editor in new tab"]) {
      expect(labels().filter((t) => t?.includes(entry))).toHaveLength(1)
    }
    // Nor a separator with nothing after it.
    const menu = screen.getByRole("menu")
    expect(menu.lastElementChild?.getAttribute("role")).not.toBe("separator")
  })

  it("adds nothing when the pane IS the agent's own tab", async () => {
    render(
      <PaneMenu
        subject={{ kind: "agent", session: session() }}
        pane={target}
        appearance="header"
        settingsDrill={false}
      />,
    )
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    expect(screen.queryByText("Terminal")).toBeNull()
    expect(labels().some((t) => t?.includes("Close…"))).toBe(false)
  })

  it("heads a terminal's own menu with the same word as the group in an agent's", async () => {
    render(
      <PaneMenu
        subject={{
          kind: "terminal",
          terminalId: "t9",
          owner: { kind: "standalone" },
        }}
        pane={{
          kind: "terminal",
          terminalId: "t9",
          owner: { kind: "standalone" },
        }}
        appearance="header"
        settingsDrill={false}
      />,
    )
    await openFrom(screen.getByLabelText("Terminal actions"))
    expect(labels().some((t) => t?.includes("Close…"))).toBe(true)
    expect(screen.getByText("Terminal")).toBeTruthy()
  })
})

// EVERY GROUP HAS A HEADING. The agent's body is seven groups and each says what
// it is about, in menu order; a group that renders nothing renders no heading.
describe("the headings of the agent's menu", () => {
  const ORDER = [
    "Input",
    "Tabs and project",
    "Running",
    "Agent",
    "Startup",
    "Worktree",
    "Remove",
  ]

  // The group labels, in document order, as the primitive paints them.
  function headings() {
    return Array.from(
      document.querySelectorAll('[data-slot="dropdown-menu-label"]'),
    ).map((el) => el.textContent)
  }

  function standaloneSession(): SessionView {
    return {
      ...session(),
      workspace: {
        kind: "folder",
        folder_path: "/home/u/notes",
        folder_label: "~/notes",
        repo_status: { kind: "not_a_repository" },
      },
    } as unknown as SessionView
  }

  it("heads every group, in order", async () => {
    registerPaneInputGroup("s1", {
      surfaceSwitch: true,
      composeSurface: false,
      keysToggle: false,
    })
    render(
      <PaneMenu
        subject={{ kind: "agent", session: session() }}
        pane={target}
        appearance="header"
        settingsDrill={false}
      />,
    )
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    expect(headings()).toEqual(ORDER)
  })

  it("drops the heading of a group that renders nothing", async () => {
    render(
      <PaneMenu
        subject={{ kind: "agent", session: standaloneSession() }}
        pane={target}
        appearance="header"
        settingsDrill={false}
      />,
    )
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    // No input published and a folder has no startup command: neither heading.
    // A folder has no project and no worktree, and its headings say so.
    expect(headings()).toEqual(["Tabs", "Running", "Agent", "Folder", "Remove"])
  })

  // The whole menu is headed, not just the two bodies: the theater exit and the
  // Settings drill are groups of their own.
  it("heads the theater exit and the Settings drill too", async () => {
    mockState = makeState(true)
    render(
      <PaneMenu
        subject={{ kind: "agent", session: session() }}
        pane={target}
        appearance="header"
        settingsDrill
      />,
    )
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    expect(headings().slice(-2)).toEqual(["Theater", "App"])
  })

  // The sidebar row is a fourth anchor on the SAME body, so it cannot drift into
  // a smaller menu than the header's.
  it("is item for item the menu the sidebar row opens", async () => {
    render(
      <PaneMenu
        subject={{ kind: "agent", session: session() }}
        pane={target}
        appearance="header"
        settingsDrill={false}
      />,
    )
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    const header = { items: labels(), headings: headings() }
    cleanup()
    render(
      <DropdownMenu>
        <DropdownMenuTrigger>row</DropdownMenuTrigger>
        <DropdownMenuContent>
          <PaneMenuBody
            subject={{ kind: "agent", session: session() }}
            settingsDrill={false}
          />
        </DropdownMenuContent>
      </DropdownMenu>,
    )
    await openFrom(screen.getByText("row"))
    expect({ items: labels(), headings: headings() }).toEqual(header)
  })
})

// THE INPUT GROUP'S ROWS. The pane's answer decides them; the width decides only
// where the terminal-keys toggle is drawn, so it is in exactly one place.
describe("the input group's rows", () => {
  const pane = (over: Partial<Parameters<typeof registerPaneInputGroup>[1]>) =>
    registerPaneInputGroup("s1", {
      surfaceSwitch: true,
      composeSurface: false,
      keysToggle: true,
      ...over,
    })

  async function openHeader() {
    render(
      <PaneMenu
        subject={{ kind: "agent", session: session() }}
        pane={target}
        appearance="header"
        settingsDrill={false}
      />,
    )
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
  }

  it("offers the way to direct typing while the box is up, and the way back while it is not", async () => {
    pane({ composeSurface: true })
    await openHeader()
    expect(labels()).toContain("Type directly in the terminal")
    expect(labels()).not.toContain("Use virtual input")
    cleanup()
    pane({ composeSurface: false })
    await openHeader()
    expect(labels()).toContain("Use virtual input")
    expect(labels()).not.toContain("Type directly in the terminal")
  })

  it("carries no switch where the setting has decided", async () => {
    pane({ surfaceSwitch: false })
    await openHeader()
    expect(labels()).not.toContain("Use virtual input")
    expect(labels()).not.toContain("Type directly in the terminal")
  })

  it("carries the keys row on a computer, reading Show or Hide by state", async () => {
    pane({})
    await openHeader()
    expect(labels()).toContain("Hide terminal keys")
    cleanup()
    mockState = {
      ...makeState(false),
      bootstrap: { ...makeState(false).bootstrap, mobile_accessory_bar: false },
    } as unknown as DuxState
    await openHeader()
    expect(labels()).toContain("Show terminal keys")
  })

  it("leaves the keys row to the action cluster on a phone", async () => {
    Object.defineProperty(window, "innerWidth", {
      value: 500,
      configurable: true,
    })
    pane({})
    await openHeader()
    expect(labels()).not.toContain("Show terminal keys")
    expect(labels()).not.toContain("Hide terminal keys")
    expect(labels()).toContain("Use virtual input")
  })

  // A companion terminal's pane publishes under the TERMINAL's id while the
  // menu over it is the agent's, so the group is read from the pane on screen
  // and a sibling pane's answer says nothing about it.
  // Over an agent with its dock, the header's menu is handed the part typing
  // goes to, and Attach a file… sends the file there rather than to the agent.
  it("attaches to the dock terminal typing goes to, not to the agent beside it", async () => {
    const toAgent = vi.fn()
    const toDock = vi.fn()
    registerAttachCapability("s1", toAgent)
    registerAttachCapability("t7", toDock)
    registerPaneInputGroup("t7", { surfaceSwitch: false, keysToggle: false })
    render(
      <PaneMenu
        subject={{ kind: "agent", session: session() }}
        pane={{
          kind: "terminal",
          terminalId: "t7",
          owner: { kind: "session", sessionId: "s1" },
        }}
        appearance="header"
        settingsDrill={false}
      />,
    )
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    fireEvent.click(screen.getByText("Attach a file…"))
    expect(toDock).toHaveBeenCalledTimes(1)
    expect(toAgent).not.toHaveBeenCalled()
  })

  it("reads the pane on screen over a companion terminal, not a sibling's", async () => {
    pane({}) // the agent's own tab, "s1": not the pane on screen
    render(
      <PaneMenu
        subject={{ kind: "agent", session: session() }}
        pane={{
          kind: "terminal",
          terminalId: "t7",
          owner: { kind: "session", sessionId: "s1" },
        }}
        appearance="header"
        settingsDrill={false}
      />,
    )
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    expect(labels()).not.toContain("Use virtual input")
    cleanup()
    registerPaneInputGroup("t7", {
      surfaceSwitch: true,
      composeSurface: false,
      keysToggle: false,
    })
    render(
      <PaneMenu
        subject={{ kind: "agent", session: session() }}
        pane={{
          kind: "terminal",
          terminalId: "t7",
          owner: { kind: "session", sessionId: "s1" },
        }}
        appearance="header"
        settingsDrill={false}
      />,
    )
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    expect(labels()).toContain("Use virtual input")
  })

})

// THE COMPUTER'S ANCHORS. The desktop pane header's `⋯` is the same menu the
// phone's flap opens, in a trigger that matches the header's cluster instead of
// the flap's bare circle, and the pill it hands over to in theater opens it too.
// Two anchors, one body: the header and the sidebar row must never be two
// different menus about one agent.
describe("the pane menu at the computer's anchors", () => {
  // THE COMPUTER'S PILL, under the same rule. Theater unmounts the sidebar and
  // the header together, so the desktop pill carrying only the app menu left a
  // computer in this mode with no route to the agent's own actions at all,
  // which is exactly the gap the phone's merge closed.
  it("carries the same body from the desktop pill, with the app menu inside it", async () => {
    mockState = makeState(true)
    registerPaneInputGroup("s1", { surfaceSwitch: true, keysToggle: false })
    render(<TheaterPill target={target} session={session()} />)
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    const items = labels()
    expect(items.some((t) => t?.includes("Rename agent…"))).toBe(true)
    expect(items.some((t) => t?.includes("Delete agent…"))).toBe(true)
    expect(items.some((t) => t?.includes("Use virtual input"))).toBe(true)
    expect(items.some((t) => t?.includes("Leave theater mode"))).toBe(true)
    // The app menu is still reachable, as the drill named for the cog the mode
    // took away.
    expect(items.some((t) => t?.includes("Settings"))).toBe(true)
  })

  it("opens the whole agent menu, not a header-sized subset", async () => {
    registerPaneInputGroup("s1", { surfaceSwitch: true, keysToggle: false })
    render(<PaneMenu
        subject={{ kind: "agent", session: session() }}
        appearance="header"
        settingsDrill={false}
      />)
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    const items = labels()
    expect(items.some((t) => t?.includes("Use virtual input"))).toBe(true)
    expect(items.some((t) => t?.includes("Rename agent…"))).toBe(true)
    expect(items.some((t) => t?.includes("Delete agent…"))).toBe(true)
    // Everything except the drill: the cog is in this very header, so the whole
    // menu here is the whole PANE menu and not a second copy of the app's.
    expect(items.some((t) => t?.includes("Settings"))).toBe(false)
    expect(screen.getByText("Input")).toBeTruthy()
  })

  it("says why the folded Macros… row is disabled, as its description", async () => {
    render(<PaneMenu
        subject={{ kind: "agent", session: session() }}
        appearance="header"
        settingsDrill={false}
        folded={{
          theater: () => {},
          macros: () => {},
          macrosBlocked: "Take over to send macros",
        }}
      />)
    await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
    const macros = screen.getByRole("menuitem", { name: "Macros…" })
    expect(macros.getAttribute("aria-disabled")).toBe("true")
    expect(macros.getAttribute("aria-describedby")).toBeTruthy()
    expect(
      document.getElementById(macros.getAttribute("aria-describedby")!)?.textContent,
    ).toBe("Take over to send macros")
  })

  it("names itself what every other anchor names itself", () => {
    // One name across the surfaces, so a screen reader and a voice command do
    // not have to learn which anchor is on screen.
    render(<PaneMenu
        subject={{ kind: "agent", session: session() }}
        appearance="header"
        settingsDrill={false}
      />)
    expect(screen.getByLabelText(PANE_MENU_AGENT_LABEL)).toBeTruthy()
  })

  it("wears the header cluster's treatment, not the flap's circle", () => {
    // The cluster is one family (outline) at one height token; the flap and the
    // pill are each ONE rounded surface, where a bordered button reads as two.
    render(<PaneMenu
        subject={{ kind: "agent", session: session() }}
        appearance="header"
        settingsDrill={false}
      />)
    const trigger = screen.getByLabelText(PANE_MENU_AGENT_LABEL)
    expect(trigger.className).toContain("size-8")
    // 40px square under a finger, like the rest of the header's cluster.
    expect(trigger.className).toContain("pointer-coarse:size-10")
    expect(trigger.className).not.toContain("rounded-full")

    cleanup()
    render(<MobileActionFlap target={target} subject={{ kind: "agent", session: session() }} band="strip" />)
    const clusterTrigger = screen.getByLabelText(PANE_MENU_AGENT_LABEL)
    expect(clusterTrigger.className).toContain("size-10")
    expect(clusterTrigger.className).toContain("rounded-full")
  })
})

// THE SETTINGS DRILL RENDERS ONLY WHERE THE APP-MENU COG IS NOT ON SCREEN.
//
// One table per anchor, because the rule is about the chrome AROUND the anchor
// and nothing inside the menu can see it. The sidebar and hub rows are the same
// component at both widths and are covered where that component is rendered
// whole (`FlatAgentList.test.tsx`); everything else that anchors this menu is
// here.
describe("the Settings drill, per anchor", () => {
  const anchors: {
    name: string
    drill: boolean
    render: () => void
  }[] = [
    {
      // A phone pane screen's header is Back and identity: no cog travelled
      // with it from the hub.
      name: "the phone's docked flap",
      drill: true,
      render: () =>
        render(
          <MobileActionFlap
            target={target}
            subject={{ kind: "agent", session: session() }}
            band="strip"
          />,
        ),
    },
    {
      // Theater unmounts the top bar on a phone and the header stack on a
      // computer, and the cog goes with it either way.
      name: "the floating pill on a phone",
      drill: true,
      render: () => {
        mockState = makeState(true)
        render(
          <TheaterPill
            target={target}
            session={session()}
            variant="mobile"
            flight="floating"
          />,
        )
      },
    },
    {
      name: "the floating pill on a computer",
      drill: true,
      render: () => {
        mockState = makeState(true)
        render(<TheaterPill target={target} session={session()} />)
      },
    },
    {
      // The cog is mounted in this very header, a couple of controls to the
      // right, for as long as this `⋯` exists.
      name: "the desktop pane header",
      drill: false,
      render: () =>
        render(
          <PaneMenu
            subject={{ kind: "agent", session: session() }}
            appearance="header"
            settingsDrill={false}
          />,
        ),
    },
  ]

  for (const anchor of anchors) {
    it(`${anchor.drill ? "drills into the app menu from" : "leaves the app menu to the cog at"} ${anchor.name}`, async () => {
      anchor.render()
      await openFrom(screen.getByLabelText(PANE_MENU_AGENT_LABEL))
      const items = labels()
      expect(items.some((t) => t?.includes("Settings"))).toBe(anchor.drill)
      // NOTHING ELSE IN THE BODY MOVES WITH IT: the gate is the last row, not a
      // second menu.
      expect(items.some((t) => t?.includes("Rename agent…"))).toBe(true)
      expect(items.some((t) => t?.includes("Delete agent…"))).toBe(true)
    })
  }
})
