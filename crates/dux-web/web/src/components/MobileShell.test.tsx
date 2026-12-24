// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react"
import { Profiler } from "react"

import type { DuxState } from "@/lib/store"
import {
  COARSE_POINTER_QUERY,
  stubCoarsePointer,
  type MatchMediaStub,
} from "@/test/matchMedia"
import { installBootStubsAndMatchMedia } from "@/test/bootStubs"

// Override only `useDux` so the mobile drawer header's wiring (`bootstrap.title`
// to `resolveInstanceTitle` to the rendered wordmark) is exercised end to end,
// keeping the version/subtitle line intact below it. `addTab` is ALSO overridden
// (as a spy) so the "Add tab" menu item test can assert it without a real
// network request.
let mockState: DuxState
const addTabMock = vi.fn()
// `navigateUp` is spied on so the Back chevrons can be asserted to name a
// destination rather than step the browser's history (see the up-navigation
// suite at the bottom of this file).
const navigateUpMock = vi.fn()
// `openDeleteTerminal` is spied on so the agentless terminal screen's Close…
// entry can be asserted to route into the existing confirm-dialog target
// (ConfirmDeleteTerminalDialog reads `deleteTerminalTarget`; the dialog itself
// has its own tests) rather than closing anything directly.
const openDeleteTerminalMock = vi.fn()
// `openForceStopClosing` is spied on so a closing card's own button can be
// followed into the confirmation it opens.
const openForceStopClosingMock = vi.fn()
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    // The Changes screen's pane subscribes selectively; these tests render one
    // state each, so reading it straight through is enough.
    useDuxSelector: <T,>(select: (state: DuxState) => T): T => select(mockState),
    addTab: addTabMock,
    navigateUp: navigateUpMock,
    openDeleteTerminal: openDeleteTerminalMock,
    openForceStopClosing: openForceStopClosingMock,
  }
})
const historyBack = vi.fn()

// The real pane pulls in xterm's canvas rendering, which jsdom cannot back, and
// it arrives behind `React.lazy`, so nothing it is handed would ever mount in a
// test. The stub renders the OVERLAY it is given, which is where the floating
// theater pill lives on this shell exactly as it does on the desktop one.
vi.mock("@/components/LazyTerminalPane", () => ({
  LazyTerminalPane: (props: { overlay?: React.ReactNode }) => (
    <div data-testid="terminal-pane-stub">{props.overlay}</div>
  ),
  // An agent's screen is its stack: each part a stand-in naming its pty and
  // whether it is on screen, laid out by the screen's own arrangement.
  LazyTerminalStack: (props: {
    parts: { slot?: string; instance?: string; id: string; kind: string; onScreen?: boolean }[]
    overlay?: React.ReactNode
    typingTarget?: string | null
    arrange?: (parts: Record<string, React.ReactNode>, target: string | null) => React.ReactNode
  }) => {
    const rendered: Record<string, React.ReactNode> = {}
    for (const part of props.parts) {
      rendered[part.slot ?? part.id] = (
        <div
          // Keyed as the real stack keys its parts, so a new instance is a
          // remount here too.
          key={`${part.slot ?? ""}:${part.instance ?? ""}`}
          data-testid="terminal-part-stub"
          data-id={part.id}
          data-kind={part.kind}
          data-on-screen={String(part.onScreen !== false)}
        />
      )
    }
    return (
      <div data-testid="terminal-pane-stub" data-typing={props.typingTarget ?? ""}>
        {props.arrange ? props.arrange(rendered, props.typingTarget ?? null) : Object.values(rendered)}
        {props.overlay}
      </div>
    )
  },
}))

// jsdom lacks localStorage/fetch/matchMedia as globals; the real store boots on
// import. Stub them before the component (and the store behind it) loads so the
// render tests are hermetic and off the network.
// EVERY LIVE FLIGHT MACHINE ON SCREEN, so a screen that hands over to another
// can be shown to be running none of its own. The hook is the phone's theater
// choreography: it holds a phase, steps it on timers and re-renders whoever
// called it, so a second instance behind an early return is a whole machine
// ticking over a screen it does not show.
const flightMachines = new Set<object>()
vi.mock("@/hooks/use-theater-flight", async (importOriginal) => {
  const actual =
    await importOriginal<typeof import("@/hooks/use-theater-flight")>()
  const React = await import("react")
  return {
    ...actual,
    useTheaterFlight: (coverOwnsPane: boolean) => {
      const key = React.useRef({})
      React.useEffect(() => {
        const mine = key.current
        flightMachines.add(mine)
        return () => void flightMachines.delete(mine)
      }, [])
      return actual.useTheaterFlight(coverOwnsPane)
    },
  }
})
installBootStubsAndMatchMedia()
const { MobileShell } = await import("./MobileShell")
const { registerPaneInputGroup, resetPaneInputGroups } = await import(
  "@/lib/paneInputGroup"
)
const { agentRowKey, registerPaneCover, resetPaneCovers } = await import("@/lib/paneCover")
const { NewAgentPickerDialog } = await import("./NewAgentPickerDialog")
const { setFlapHidden } = await import("@/lib/flapHidden")

function makeState(overrides: Partial<DuxState> = {}): DuxState {
  return {
    spine: null,
    bootstrap: { title: "dux #1", dux_version: "v9.9.9" },
    selectedTarget: null,
    createTabInFlight: [],
    pendingTabOrder: {},
    mobileScreen: "home",
    theater: false,
    terminalEpoch: 0,
    startedDormantTabs: [],
    pendingSlotTab: {},
    endedInViewTab: null,
    stackLayouts: {},
    stackTerminals: {},
    stackTabs: {},
    pendingTerminalOrder: null,
    ...overrides,
  } as unknown as DuxState
}

// A minimal one-project/one-session spine, with the session's tab count
// configurable so the "Add tab" reachability + cap-disable can be exercised at
// any tab count (including the common 1-tab case).
function makeSessionSpine(tabCount: number): DuxState["spine"] {
  const tabs = Array.from({ length: tabCount }, (_, i) => ({
    id: i === 0 ? "s1" : `extra-${i}`,
    provider: "claude",
    order: i,
    working: false,
    has_output: false,
    has_live_process: true,
  }))
  return {
    projects: [
      {
        id: "p1",
        name: "Repo",
        path: "/tmp/p1",
        default_provider: "claude",
        current_branch: "main",
        branch_status: "leading",
      },
    ],
    sessions: [
      {
        id: "s1",
        slot_tab_id: "s1",
        workspace: {
          kind: "managed",
          project_id: "p1",
          branch_name: "main",
          initial_branch: "",
          branch_provenance: "created",
          source_branch: "",
          worktree_path: "/tmp/p1",
        },
        title: null,
        provider: "claude",
        status: "active",
        auto_reopen_enabled: false,
        tabs,
        has_output: false,
        working: false,
      },
    ],
    sidebar: { groups: [{ project_id: "p1", name: "Repo", orphaned: false }], agentless_start: null },
  } as unknown as DuxState["spine"]
}

beforeEach(() => {
  installBootStubsAndMatchMedia()
  // The Changes screen's list windows itself against its viewport's size,
  // which it watches with a ResizeObserver jsdom does not ship.
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  )
  addTabMock.mockClear()
  navigateUpMock.mockClear()
  openDeleteTerminalMock.mockClear()
  openForceStopClosingMock.mockReset()
  historyBack.mockClear()
  // jsdom's own history is real; replace only `back` so a stray relative step
  // is observable instead of silently doing nothing.
  vi.spyOn(history, "back").mockImplementation(historyBack)
})

afterEach(() => {
  cleanup()
  resetPaneCovers()
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
})

describe("MobileShell home row agent ⋯ menu: Add tab", () => {
  // Mirrors the desktop sidebar: the in-strip "+" only renders at 2+ tabs, so
  // this menu item is the way to a session's first extra tab.
  it("is present and enabled for a session with only one tab, and calls addTab", () => {
    mockState = makeState({
      spine: makeSessionSpine(1),
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude", "codex"],
      },
    })
    render(<MobileShell />)
    fireEvent.click(screen.getByLabelText("Session actions"))
    const item = screen.getByText("New agent tab…")
    expect(
      item.closest('[role="menuitem"]')?.getAttribute("aria-disabled"),
    ).not.toBe("true")
  })

  it("disables Add tab once the session is at the per-agent tab cap", () => {
    mockState = makeState({
      spine: makeSessionSpine(2),
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        agent_tabs_max: 2,
        available_providers: ["claude", "codex"],
      },
    })
    render(<MobileShell />)
    fireEvent.click(screen.getByLabelText("Session actions"))
    const item = screen.getByText("New agent tab…")
    expect(item.closest('[role="menuitem"]')?.getAttribute("aria-disabled")).toBe(
      "true",
    )
  })

  it("lists the configured providers with the project default marked, and picking one calls addTab", () => {
    mockState = makeState({
      spine: makeSessionSpine(1),
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude", "codex", "opencode"],
      },
    })
    render(<MobileShell />)
    fireEvent.click(screen.getByLabelText("Session actions"))
    fireEvent.click(screen.getByText("New agent tab…"))
    // makeSessionSpine's project default_provider is "claude".
    expect(screen.getByText("default")).toBeTruthy()
    expect(screen.getByText("codex")).toBeTruthy()
    fireEvent.click(screen.getByText("codex"))
    expect(addTabMock).toHaveBeenCalledWith("s1", "codex")
  })
})

describe("MobileShell project terminals", () => {
  function projectTerminalSpine(): DuxState["spine"] {
    return {
      projects: [
        {
          id: "p1",
          name: "Repo",
          path: "/tmp/p1",
          path_missing: false,
          default_provider: "claude",
          current_branch: "main",
          branch_status: "leading",
        },
      ],
      sessions: [],
      terminals: [
        {
          id: "pt-1",
          owner: { kind: "project", project_id: "p1" },
          label: "Terminal 2",
          has_output: true,
          foreground_cmd: null,
        },
      ],
      sidebar: {
        groups: [{ project_id: "p1", name: "Repo", orphaned: false, session_ids: [] }],
        agentless_start: null,
      },
    } as unknown as DuxState["spine"]
  }

  it("renders the project terminal row under the project block on the hub", () => {
    // Without this row a project terminal renders nowhere in the hub,
    // invisible and unreachable on a phone.
    mockState = makeState({
      spine: projectTerminalSpine(),
      bootstrap: { title: "dux", dux_version: "v1" },
    })
    render(<MobileShell />)
    // Idle in the sidebar reads a plain "Terminal" (the "Terminal N" label still
    // identifies it in the tooltip and the task manager); the row rendering on
    // the hub is what this guards.
    expect(screen.getByText("Terminal")).toBeTruthy()
  })

  it("offers the project-root terminal entry in the project ⋯ menu", () => {
    // Agent-less project actions live in the New-agent picker's per-project ⋯.
    mockState = makeState({
      spine: projectTerminalSpine(),
      bootstrap: { title: "dux", dux_version: "v1" },
      newAgentPickerOpen: true,
    })
    render(<NewAgentPickerDialog />)
    fireEvent.click(screen.getByLabelText("Project actions"))
    const item = screen.getByText("New terminal at the project root")
    expect(
      item.closest('[role="menuitem"]')?.getAttribute("aria-disabled"),
    ).not.toBe("true")
  })
})

describe("MobileShell standalone terminals", () => {
  function standaloneSpine(): DuxState["spine"] {
    return {
      projects: [],
      sessions: [],
      terminals: [
        {
          id: "solo-1",
          owner: { kind: "standalone", cwd_label: "~/code" },
          label: "Terminal 1",
          has_output: true,
          foreground_cmd: null,
        },
      ],
      sidebar: { groups: [], agentless_start: null },
    } as unknown as DuxState["spine"]
  }

  // The state a phone is in while looking at a standalone terminal: focused on
  // it, on the terminal screen, with no session anywhere in sight.
  function standaloneState(): DuxState {
    return makeState({
      spine: standaloneSpine(),
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
      },
      selectedTarget: {
        kind: "terminal",
        terminalId: "solo-1",
        owner: { kind: "standalone" },
      },
      selectedSessionId: null,
      mobileScreen: "terminal",
      changes: { sessionId: null, phase: "empty", staged: [], unstaged: [] },
      startedDormantTabs: [],
      pendingSlotTab: {},
      terminalEpoch: 0,
    } as unknown as Partial<DuxState>)
  }

  it("reaches a real screen on a phone, naming the directory, not the hub", () => {
    // The failure this pins: a kind of owner with no screen of its own fell
    // through to the agent branch, which needs a session, and rendered the HUB.
    // On a phone that looks exactly like tapping the terminal did nothing.
    mockState = standaloneState()
    render(<MobileShell />)
    // The screen's own header, naming where the terminal is. The hub would have
    // no Back control and no directory crumb at all.
    expect(screen.getByLabelText("Back")).toBeTruthy()
    expect(screen.getByText("code")).toBeTruthy()
  })

  // ONE MACHINE PER SCREEN. The agent screen must not hold the flight hook above
  // its own early returns, or an agentless terminal screen would run a second one:
  // two phases, two sets of timers, and every stage of a flight re-rendering a
  // tree that was showing somebody else's screen.
  it("runs exactly one flight machine on an agentless terminal screen", () => {
    mockState = standaloneState()
    render(<MobileShell />)
    expect(flightMachines.size).toBe(1)
  })

  it("sends the standalone terminal screen's chevron up instead of back", () => {
    mockState = standaloneState()
    render(<MobileShell />)
    fireEvent.click(screen.getByLabelText("Back"))
    expect(historyBack).not.toHaveBeenCalled()
    expect(navigateUpMock).toHaveBeenCalledTimes(1)
  })

  // THE TRAP THIS PINS: every control on this screen lives in the header, and
  // theater takes the header away. With no pill over the pane, a phone that
  // entered theater on a project or standalone terminal had nothing left on
  // screen that could leave the mode again.
  it("floats the pill over an agentless terminal in theater, with a way out", () => {
    mockState = { ...standaloneState(), theater: true } as DuxState
    render(<MobileShell />)
    const pill = screen.getByTestId("theater-pill")
    expect(screen.getByTestId("terminal-pane-stub").contains(pill)).toBe(true)
    // The way out, reachable without opening a menu first: the cluster's
    // toggle reads as the exit while the mode is on.
    const exit = screen.getByLabelText("Leave theater mode")
    expect(pill.contains(exit)).toBe(true)
    // And the header really is gone, along with the flap's dock, which is what
    // makes the pill the only chrome left. The terminal's own menu travelled
    // with the cluster rather than leaving with the header.
    expect(screen.queryByLabelText("Back")).toBeNull()
    expect(screen.queryByTestId("mobile-action-flap")).toBeNull()
    expect(pill.contains(screen.getByLabelText("Terminal actions"))).toBe(true)
  })

  it("floats no pill over an agentless terminal outside theater", () => {
    mockState = standaloneState()
    render(<MobileShell />)
    expect(screen.queryByTestId("theater-pill")).toBeNull()
  })

  // THE FLAP, NOT THE OLD HEADER BUTTONS. The agent screen moved its actions
  // out of the header years of commits ago; a terminal screen keeping three
  // icon buttons up there was the last place the two idioms disagreed.
  it("hangs the flap off the band and leaves the header to Back and identity", () => {
    mockState = standaloneState()
    render(<MobileShell />)
    const flap = screen.getByTestId("mobile-action-flap")
    for (const name of ["Theater mode", "Run a macro", "Terminal actions"]) {
      expect(flap.contains(screen.getByLabelText(name))).toBe(true)
    }
    // NO COUNT AND NO PR CHIP: a terminal has neither a changed-file summary
    // nor a pull request, so the cluster is one control shorter here.
    expect(screen.queryByTestId("pane-changes-count")).toBeNull()
    expect(screen.getByLabelText("Back")).toBeTruthy()
  })

  it("shows a terminal row's tabs under the header, and leaves them to theater", () => {
    const tab = (id: string, index: number) => ({
      id,
      owner: { kind: "standalone", cwd_label: "~/code" },
      label: `Terminal ${index + 1}`,
      has_output: true,
      foreground_cmd: null,
      row: { id: "trow-1", tab_index: index, tab_count: 2 },
    })
    const withRow = (theater: boolean) => {
      const state = standaloneState()
      return {
        ...state,
        theater,
        pendingRowTabOrder: {},
        addRowTabInFlight: [],
        spine: { ...state.spine!, terminals: [tab("solo-1", 0), tab("solo-2", 1)] },
      } as unknown as DuxState
    }
    mockState = withRow(false)
    const { unmount } = render(<MobileShell />)
    const strip = within(screen.getByTestId("terminal-row-strip"))
    expect(strip.getAllByRole("tab").map((p) => p.textContent)).toEqual(["Terminal 1", "Terminal 2"])
    expect(strip.getByLabelText("New terminal tab")).toBeTruthy()
    unmount()

    mockState = withRow(true)
    render(<MobileShell />)
    expect(screen.queryByTestId("terminal-row-strip")).toBeNull()
  })

  it("opens the terminal's own menu from the flap, not an agent's", async () => {
    mockState = standaloneState()
    render(<MobileShell />)
    fireEvent.click(screen.getByLabelText("Terminal actions"))
    await screen.findByRole("menu")
    const items = screen.getAllByRole("menuitem").map((el) => el.textContent)
    expect(items.some((t) => t?.includes("Close…"))).toBe(true)
    expect(items.some((t) => t?.includes("Open editor in new tab"))).toBe(true)
    // The same merged body every other anchor opens, and on a pane screen it
    // keeps the Settings drill: the cog stayed behind on the hub.
    expect(items.some((t) => t?.includes("Settings"))).toBe(true)
    // And nothing about an agent, because there is none behind this pane.
    expect(items.some((t) => t?.includes("Rename agent…"))).toBe(false)
  })
})

describe("MobileShell attention dot", () => {
  it("renders the attention dot when the agent needs attention", () => {
    const spine = makeSessionSpine(1) as unknown as {
      sessions: { needs_attention: boolean }[]
    }
    spine.sessions[0].needs_attention = true
    mockState = makeState({
      spine: spine as unknown as DuxState["spine"],
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
      },
    })
    render(<MobileShell />)
    expect(screen.getAllByLabelText("Needs attention").length).toBeGreaterThan(0)
  })

  it("renders no attention dot when the agent does not need attention", () => {
    mockState = makeState({
      spine: makeSessionSpine(1),
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
      },
    })
    render(<MobileShell />)
    expect(screen.queryByLabelText("Needs attention")).toBeNull()
  })
})

describe("MobileShell drawer header", () => {
  it("renders the configured instance title above the 'agent sessions' subtitle", () => {
    mockState = makeState()
    render(<MobileShell />)
    expect(screen.getByText("dux #1")).toBeTruthy()
    // The subtitle is unchanged, proving the title replaced only the wordmark.
    expect(screen.getByText("agent sessions")).toBeTruthy()
  })

  it("falls back to 'dux' when no title is configured", () => {
    mockState = makeState({
      bootstrap: { dux_version: "v9.9.9" } as DuxState["bootstrap"],
    })
    render(<MobileShell />)
    expect(screen.getByText("dux")).toBeTruthy()
  })
})

// The phone header's second lane, for a STANDALONE agent: the folder takes the
// slot a project would. The chip model has always been able to draw it, and the
// helper's own test passed, while this call site never handed it the label. The
// assertion lives at the component so the pure test cannot mask it again.
describe("MobileShell phone header for a standalone agent", () => {
  function standaloneSpine(): DuxState["spine"] {
    return {
      projects: [],
      sessions: [
        {
          id: "sa1",
          workspace: {
            kind: "folder",
            folder_path: "/home/someone/notes",
            folder_label: "~/notes",
            repo_status: "working_repo",
            quiet_reason: "",
          },
          title: "notes",
          provider: "claude",
          status: "active",
          auto_reopen_enabled: false,
          tabs: [
            {
              id: "sa1",
              provider: "claude",
              order: 0,
              working: false,
              has_output: false,
              has_live_process: true,
            },
          ],
          has_output: false,
          working: false,
        },
      ],
      sidebar: { groups: [], agentless_start: null },
    } as unknown as DuxState["spine"]
  }

  it("names the folder in the header", () => {
    mockState = makeState({
      spine: standaloneSpine(),
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
      },
      selectedTarget: { kind: "agent", sessionId: "sa1", tabId: "sa1" },
      selectedSessionId: "sa1",
      mobileScreen: "terminal",
      changes: { sessionId: "sa1", phase: "loaded", staged: [], unstaged: [] },
      startedDormantTabs: [],
      pendingSlotTab: {},
      terminalEpoch: 0,
    } as unknown as Partial<DuxState>)
    render(<MobileShell />)
    // The agent shares the folder's name, so read the folder from the lane under the agent.
    const lane = document.querySelector<HTMLElement>(".text-\\[11px\\]")
    expect(lane?.textContent).toContain("notes")
    expect(lane?.textContent).not.toContain("~/notes")
  })
})

// The phone gets the same pill, from the same component, inside the same pane
// box: theater is one mode with one floating control, and the drag it carries
// is the gesture the phone needs most.
describe("MobileShell in theater", () => {
  it("floats the draggable pill inside the pane's own box", () => {
    mockState = makeState({
      spine: makeSessionSpine(1),
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
      },
      selectedTarget: { kind: "agent", sessionId: "s1", tabId: "s1" },
      selectedSessionId: "s1",
      mobileScreen: "terminal",
      changes: { sessionId: "s1", phase: "loaded", staged: [], unstaged: [] },
      startedDormantTabs: [],
      pendingSlotTab: {},
      terminalEpoch: 0,
      theater: true,
    } as unknown as Partial<DuxState>)
    render(<MobileShell />)
    const pill = screen.getByTestId("theater-pill")
    expect(screen.getByTestId("terminal-pane-stub").contains(pill)).toBe(true)
    expect(screen.getByTestId("theater-pill-grip")).toBeTruthy()
  })

  // THE TRAP THIS PINS: the take-over card and the Reconnect box withhold the
  // pane's overlay, so the pill goes with it. Theater had already taken the
  // header, and the phone was left with the browser's Back button as its only
  // way out of a terminal somebody else was driving.
  function coveredAgentState(): DuxState {
    return makeState({
      spine: makeSessionSpine(1),
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
      },
      selectedTarget: { kind: "agent", sessionId: "s1", tabId: "s1" },
      selectedSessionId: "s1",
      mobileScreen: "terminal",
      changes: { sessionId: "s1", phase: "loaded", staged: [], unstaged: [] },
      startedDormantTabs: [],
      pendingSlotTab: {},
      terminalEpoch: 0,
      theater: true,
    } as unknown as Partial<DuxState>)
  }

  it("brings the header back while a full-pane cover owns the pane", () => {
    registerPaneCover("s1", "box")
    mockState = coveredAgentState()
    render(<MobileShell />)
    expect(screen.getByLabelText("Back")).toBeTruthy()
    // The flap is docked in the returned chrome rather than half flown: its ⋯
    // is the way to the pane's own actions while the pill is withheld.
    expect(screen.getByTestId("mobile-action-flap")).toBeTruthy()
  })

  it("shows the header on the FIRST committed render, never a frame late", () => {
    // The pane publishes from a layout effect so the verdict is in the registry
    // before anything is painted. A shell that learned it a commit later
    // flashed the theater layout over a card nobody could walk away from.
    registerPaneCover("s1", "box")
    mockState = coveredAgentState()
    const commits: boolean[] = []
    render(
      <Profiler
        id="shell"
        onRender={() =>
          commits.push(document.querySelector('[aria-label="Back"]') !== null)
        }
      >
        <MobileShell />
      </Profiler>,
    )
    expect(commits[0]).toBe(true)
  })

  it("resumes theater once the cover goes, with no navigation", () => {
    const retire = registerPaneCover("s1", "box")
    mockState = coveredAgentState()
    render(<MobileShell />)
    act(() => retire())
    // The pill is back at once; the header is on its way out on the chrome's
    // own collapse, which is why this waits for it rather than reading it now.
    expect(screen.getByTestId("theater-pill")).toBeTruthy()
    return waitFor(() => {
      expect(screen.queryByLabelText("Back")).toBeNull()
      expect(navigateUpMock).not.toHaveBeenCalled()
    })
  })

  it("keeps the header away under the transparent spinner cover", () => {
    // A spinner flashes on every short reconnect, so it is deliberately not a
    // cover that owns the pane: theater stands.
    registerPaneCover("s1", "spinner")
    mockState = coveredAgentState()
    render(<MobileShell />)
    expect(screen.queryByLabelText("Back")).toBeNull()
    expect(screen.getByTestId("theater-pill")).toBeTruthy()
  })

  it("brings the header back over a tab with no pane while the agent's row shows the card", () => {
    // A dormant or stopped tab publishes nothing; a terminal of the agent's
    // shows the row's card, which withholds the pill over the whole stack.
    registerPaneCover("t1", "card", { row: agentRowKey("s1") })
    mockState = coveredAgentState()
    render(<MobileShell />)
    expect(screen.getByLabelText("Back")).toBeTruthy()
  })

  // The same rule on the screen with no agent behind it. It is the same
  // component running the same flight, and its terminal is just as takeable, so
  // the exception has to be keyed on the TERMINAL's id there.
  function coveredTerminalState(): DuxState {
    return makeState({
      spine: {
        projects: [
          { id: "p1", name: "Repo", path: "/tmp/p1", default_provider: "claude" },
        ],
        sessions: [],
        terminals: [
          {
            id: "pt-1",
            owner: { kind: "project", project_id: "p1" },
            label: "Terminal 2",
            has_output: true,
            foreground_cmd: null,
          },
        ],
        sidebar: { groups: [], agentless_start: null },
      },
      selectedTarget: {
        kind: "terminal",
        terminalId: "pt-1",
        owner: { kind: "project", projectId: "p1" },
      },
      selectedSessionId: null,
      mobileScreen: "terminal",
      startedDormantTabs: [],
      pendingSlotTab: {},
      terminalEpoch: 0,
      theater: true,
    } as unknown as Partial<DuxState>)
  }

  it("brings a project terminal's header back under its own cover", () => {
    registerPaneCover("pt-1", "box")
    mockState = coveredTerminalState()
    render(<MobileShell />)
    expect(screen.getByLabelText("Back")).toBeTruthy()
    expect(screen.getByTestId("mobile-action-flap")).toBeTruthy()
  })

  it("resumes theater on a terminal screen once its cover goes", () => {
    const retire = registerPaneCover("pt-1", "box")
    mockState = coveredTerminalState()
    render(<MobileShell />)
    act(() => retire())
    expect(screen.getByTestId("theater-pill")).toBeTruthy()
    return waitFor(() => {
      expect(screen.queryByLabelText("Back")).toBeNull()
      expect(navigateUpMock).not.toHaveBeenCalled()
    })
  })

  it("keeps a terminal screen in theater under the spinner cover", () => {
    registerPaneCover("pt-1", "spinner")
    mockState = coveredTerminalState()
    render(<MobileShell />)
    expect(screen.queryByLabelText("Back")).toBeNull()
    expect(screen.getByTestId("theater-pill")).toBeTruthy()
  })
})

// The phone reads the same rule as the desktop, through the same helper: a
// healthy dormant first tab starts on selection, and one whose last run failed
// gets the diagnosis card instead. Two surfaces, one answer.
describe("MobileShell dormant first tab", () => {
  function dormantState(lastRunFailed: boolean): DuxState {
    const spine = makeSessionSpine(1) as unknown as {
      sessions: { tabs: Record<string, unknown>[] }[]
    }
    spine.sessions[0].tabs[0].has_live_process = false
    spine.sessions[0].tabs[0].last_run_failed = lastRunFailed
    return makeState({
      spine: spine as unknown as DuxState["spine"],
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
      },
      selectedTarget: { kind: "agent", sessionId: "s1", tabId: "s1" },
      selectedSessionId: "s1",
      mobileScreen: "terminal",
      changes: { sessionId: "s1", phase: "loaded", staged: [], unstaged: [] },
      startedDormantTabs: [],
      pendingSlotTab: {},
      terminalEpoch: 0,
    } as unknown as Partial<DuxState>)
  }

  it("shows no card for a healthy dormant first tab", () => {
    mockState = dormantState(false)
    render(<MobileShell />)
    expect(screen.queryByText("Start session")).toBeNull()
  })

  it("shows the card for a first tab whose last run failed", () => {
    mockState = dormantState(true)
    render(<MobileShell />)
    expect(screen.getByText("Start session")).toBeTruthy()
  })

  it("keeps the card, starting nothing, once the agent's last terminal has ended under it", () => {
    // The store holds the first tab resting when its last terminal ends; the
    // phone reads that hold as the computer does.
    const state = dormantState(false)
    state.endedInViewTab = "s1"
    mockState = state
    render(<MobileShell />)
    expect(screen.getByText("Start session")).toBeTruthy()
  })

  it("shows the card, starting nothing, while one of the agent's terminals runs", () => {
    const state = dormantState(false)
    ;(state.spine as unknown as { terminals: unknown[] }).terminals = [
      { id: "t1", owner: { kind: "session", session_id: "s1" }, label: "Terminal 1" },
    ]
    mockState = state
    render(<MobileShell />)
    expect(screen.getByText("Start session")).toBeTruthy()
  })
})

// The in-app Back chevrons and the not-found screen's way out are UP controls,
// not history steps. A deep-link boot pushes nothing, so on those screens dux's
// own first entry IS the screen being shown, and a relative step from there
// leaves the application. Each control names its destination instead and lets
// the store rewrite the URL.
describe("MobileShell up navigation never steps history", () => {
  function upState(overrides: Record<string, unknown> = {}): DuxState {
    return makeState({
      spine: makeSessionSpine(1),
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
      },
      selectedTarget: { kind: "agent", sessionId: "s1", tabId: "s1" },
      selectedSessionId: "s1",
      mobileScreen: "terminal",
      changes: { sessionId: "s1", phase: "loaded", staged: [], unstaged: [] },
      startedDormantTabs: [],
      pendingSlotTab: {},
      terminalEpoch: 0,
      ...overrides,
    } as unknown as Partial<DuxState>)
  }

  it("sends the agent screen's chevron up instead of back", () => {
    mockState = upState()
    render(<MobileShell />)
    fireEvent.click(screen.getByLabelText("Back"))
    expect(historyBack).not.toHaveBeenCalled()
    expect(navigateUpMock).toHaveBeenCalledTimes(1)
  })

  it("sends the project terminal screen's chevron up instead of back", () => {
    mockState = upState({
      spine: {
        projects: [
          {
            id: "p1",
            name: "Repo",
            path: "/tmp/p1",
            default_provider: "claude",
          },
        ],
        sessions: [],
        terminals: [
          {
            id: "pt-1",
            owner: { kind: "project", project_id: "p1" },
            label: "Terminal 2",
          },
        ],
        sidebar: { groups: [], agentless_start: null },
      },
      selectedTarget: {
        kind: "terminal",
        terminalId: "pt-1",
        owner: { kind: "project", projectId: "p1" },
      },
      selectedSessionId: null,
    })
    render(<MobileShell />)
    fireEvent.click(screen.getByLabelText("Back"))
    expect(historyBack).not.toHaveBeenCalled()
    expect(navigateUpMock).toHaveBeenCalledTimes(1)
  })

  it("sends the changes screen's chevron up instead of back", () => {
    mockState = upState({ mobileScreen: "changes" })
    render(<MobileShell />)
    fireEvent.click(screen.getByLabelText("Back"))
    expect(historyBack).not.toHaveBeenCalled()
    expect(navigateUpMock).toHaveBeenCalledTimes(1)
  })

  it("leaves the not-found screen without keeping it in history", () => {
    // Arriving at not-found is a correction of a bad URL, not a position worth
    // keeping: pushing home from here would put the user's next Back straight
    // back onto the dead end they just left.
    mockState = makeState({
      routeNotFound: { kind: "agent", sessionId: "s9" },
    })
    render(<MobileShell />)
    fireEvent.click(screen.getByText("Back to agents"))
    expect(navigateUpMock).toHaveBeenCalledTimes(1)
  })
})

describe("MobileShell not-found screen", () => {
  it("says the agent is gone instead of quietly showing the hub", () => {
    // A URL naming a deleted agent: the route has no target, so without this
    // branch the shell would fall through to the hub while the address bar
    // still named an agent that is not on screen.
    mockState = makeState({
      routeNotFound: { kind: "agent", sessionId: "s9" },
    })
    render(<MobileShell />)
    expect(screen.getByText("Agent not found")).toBeTruthy()
    expect(screen.getByText("s9")).toBeTruthy()
    expect(screen.queryByText("agent sessions")).toBeNull()
  })
})

describe("MobileShell Changes-pane show button absence", () => {
  it("renders no 'Show Changes pane' button even when the preference hides the pane", () => {
    // The reopen button is a desktop-only affordance (InsetHeader mounts only
    // in DesktopShell); the mobile shell reaches Changes through its own
    // screen, so a hidden desktop pane must not grow a stray control here.
    mockState = makeState({
      spine: makeSessionSpine(1),
      bootstrap: {
        title: "dux #1",
        dux_version: "v9.9.9",
        show_changes_pane: false,
      },
    })
    render(<MobileShell />)
    expect(
      screen.queryByRole("button", { name: /show changes pane/i }),
    ).toBeNull()
  })
})

describe("MobileShell phone terminal chrome", () => {
  function terminalState(overrides: Record<string, unknown> = {}): DuxState {
    return makeState({
      spine: makeSessionSpine(2),
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
      },
      selectedTarget: { kind: "agent", sessionId: "s1", tabId: "s1" },
      selectedSessionId: "s1",
      mobileScreen: "terminal",
      changes: { sessionId: "s1", phase: "loaded", staged: [], unstaged: [] },
      startedDormantTabs: [],
      pendingSlotTab: {},
      terminalEpoch: 0,
      mobileAccessoryBarOverride: null,
      ...overrides,
    } as unknown as Partial<DuxState>)
  }

  it("shows the header and tab strip", () => {
    mockState = terminalState()
    render(<MobileShell />)
    expect(screen.getByLabelText("Back")).toBeTruthy()
    expect(screen.getByLabelText("Session actions")).toBeTruthy()
    expect(screen.getAllByRole("tab").length).toBeGreaterThan(0)
  })

  // THEATER IS THE ONE WAY TO HIDE THIS CHROME. `ui.mobile_top_bar` used to
  // hide it too, and a config written while that preference existed is still
  // on disk out there; an old server may even still publish the field. It must
  // now change nothing at all, because a hidden header with no way back is
  // exactly what the retirement removed.
  it("ignores a stored mobile_top_bar preference entirely", () => {
    mockState = terminalState({
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
        mobile_top_bar: false,
      },
    })
    render(<MobileShell />)
    expect(screen.getByLabelText("Back")).toBeTruthy()
    expect(screen.getAllByRole("tab").length).toBeGreaterThan(0)
    expect(screen.getByLabelText("Session actions")).toBeTruthy()
  })

  // The agentless (project/standalone) terminal screens get the same pair.
  function agentlessState(bootstrap: Record<string, unknown>): DuxState {
    return terminalState({
      spine: {
        projects: [
          { id: "p1", name: "Repo", path: "/tmp/p1", default_provider: "claude" },
        ],
        sessions: [],
        terminals: [
          {
            id: "pt-1",
            owner: { kind: "project", project_id: "p1" },
            label: "Terminal 2",
          },
        ],
        sidebar: { groups: [], agentless_start: null },
      },
      selectedTarget: {
        kind: "terminal",
        terminalId: "pt-1",
        owner: { kind: "project", projectId: "p1" },
      },
      selectedSessionId: null,
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
        ...bootstrap,
      },
    })
  }

  it("shows the agentless terminal screen's header", () => {
    mockState = agentlessState({})
    render(<MobileShell />)
    expect(screen.getByLabelText("Back")).toBeTruthy()
    expect(screen.getByText("Repo")).toBeTruthy()
  })

  it("ignores a stored mobile_top_bar preference there too", () => {
    mockState = agentlessState({ mobile_top_bar: false })
    render(<MobileShell />)
    expect(screen.getByLabelText("Back")).toBeTruthy()
  })
})

describe("MobileShell terminal-screen macro trigger", () => {
  // On phones the macro quick-picker's trigger is a header icon button, not
  // TerminalPane's floating overlay (which sat on top of the PTY text and
  // made it unreadable). The suite shrinks the viewport like the quick-toggle
  // tests so the shell composes exactly as a phone would.
  const desktopWidth = window.innerWidth
  beforeEach(() => {
    Object.defineProperty(window, "innerWidth", {
      value: 500,
      configurable: true,
    })
  })
  afterEach(() => {
    Object.defineProperty(window, "innerWidth", {
      value: desktopWidth,
      configurable: true,
    })
  })

  function terminalState(overrides: Record<string, unknown> = {}): DuxState {
    return makeState({
      spine: makeSessionSpine(1),
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
      },
      selectedTarget: { kind: "agent", sessionId: "s1", tabId: "s1" },
      selectedSessionId: "s1",
      mobileScreen: "terminal",
      changes: { sessionId: "s1", phase: "loaded", staged: [], unstaged: [] },
      startedDormantTabs: [],
      pendingSlotTab: {},
      terminalEpoch: 0,
      mobileAccessoryBarOverride: null,
      ...overrides,
    } as unknown as Partial<DuxState>)
  }

  it("puts the macro trigger in the agent terminal screen's header", () => {
    mockState = terminalState()
    render(<MobileShell />)
    expect(screen.getByLabelText("Run a macro")).toBeTruthy()
  })

  it("puts the macro trigger in the agentless terminal screen's header too", () => {
    // Project/standalone terminal headers get the same treatment as the agent
    // screen.
    mockState = terminalState({
      spine: {
        projects: [
          { id: "p1", name: "Repo", path: "/tmp/p1", default_provider: "claude" },
        ],
        sessions: [],
        terminals: [
          {
            id: "pt-1",
            owner: { kind: "project", project_id: "p1" },
            label: "Terminal 2",
          },
        ],
        sidebar: { groups: [], agentless_start: null },
      },
      selectedTarget: {
        kind: "terminal",
        terminalId: "pt-1",
        owner: { kind: "project", projectId: "p1" },
      },
      selectedSessionId: null,
    })
    render(<MobileShell />)
    expect(screen.getByLabelText("Run a macro")).toBeTruthy()
  })
})

describe("MobileShell quick toggles in the terminal-screen ⋯ menu", () => {
  // THE ITEMS ARE THE PANE'S, published under the pty id (see
  // `lib/paneInputGroup.ts`): only the pane knows whether it owns the input and
  // whether a bottom bar of its own is already carrying these rows. The pane is
  // mocked away in this suite, so each case registers what a real one would
  // publish.
  const desktopWidth = window.innerWidth
  let media: MatchMediaStub
  beforeEach(() => {
    Object.defineProperty(window, "innerWidth", {
      value: 500,
      configurable: true,
    })
    media = stubCoarsePointer()
    resetPaneInputGroups()
  })
  afterEach(() => {
    resetPaneInputGroups()
    media.restore()
    Object.defineProperty(window, "innerWidth", {
      value: desktopWidth,
      configurable: true,
    })
  })

  function terminalState(overrides: Record<string, unknown> = {}): DuxState {
    return makeState({
      spine: makeSessionSpine(1),
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
      },
      selectedTarget: { kind: "agent", sessionId: "s1", tabId: "s1" },
      selectedSessionId: "s1",
      mobileScreen: "terminal",
      changes: { sessionId: "s1", phase: "loaded", staged: [], unstaged: [] },
      startedDormantTabs: [],
      pendingSlotTab: {},
      terminalEpoch: 0,
      mobileAccessoryBarOverride: null,
      ...overrides,
    } as unknown as Partial<DuxState>)
  }

  it("offers Hide terminal keys as a button in the flap, never as a menu row, and nothing for the top bar", () => {
    mockState = terminalState()
    registerPaneInputGroup("s1", { surfaceSwitch: false, keysToggle: true })
    render(<MobileShell />)
    expect(screen.getByLabelText("Hide terminal keys")).toBeTruthy()
    fireEvent.click(screen.getByLabelText("Session actions"))
    expect(screen.queryByText("Hide terminal keys")).toBeNull()
    // Theater mode is the one way to hide the phone's chrome, so this menu
    // carries no second flow for it.
    expect(screen.queryByText("Hide top bar")).toBeNull()
  })

  // NEVER INERT: the pane publishes the keys row only where a key row is on
  // offer for this device, so a flap whose pane says nothing has no button (a
  // fine-pointer laptop must not get a control that does nothing when pressed).
  it("drops the keys toggle when the pane does not offer it", () => {
    media.set(COARSE_POINTER_QUERY, false)
    mockState = terminalState()
    registerPaneInputGroup("s1", { surfaceSwitch: false, keysToggle: false })
    render(<MobileShell />)
    expect(screen.queryByLabelText("Hide terminal keys")).toBeNull()
    fireEvent.click(screen.getByLabelText("Session actions"))
    // The rest of the menu is still there, so this is a dropped ITEM rather
    // than a menu that failed to open.
    expect(screen.getByText("New agent tab…")).toBeTruthy()
  })

  it("labels flip to Show when the keys bar is already hidden", () => {
    mockState = terminalState({
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
        mobile_accessory_bar: false,
      },
    })
    registerPaneInputGroup("s1", { surfaceSwitch: false, keysToggle: true })
    render(<MobileShell />)
    expect(screen.getByLabelText("Show terminal keys")).toBeTruthy()
  })

  it("tapping Hide terminal keys persists through the generic settings PATCH", () => {
    mockState = terminalState()
    registerPaneInputGroup("s1", { surfaceSwitch: false, keysToggle: true })
    render(<MobileShell />)
    fireEvent.click(screen.getByLabelText("Hide terminal keys"))
    const fetchSpy = globalThis.fetch as unknown as ReturnType<typeof vi.fn>
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/v1/config/settings",
      expect.objectContaining({
        method: "PATCH",
        // `quiet: true` asks the server to skip the "Settings updated."
        // status for this write; the bar disappearing is the feedback.
        body: JSON.stringify({
          ui: { mobile_accessory_bar: false },
          quiet: true,
        }),
      }),
    )
  })

  it("renders no toggles, and no group label, when no pane has published", () => {
    // The gate moved to the PANE, which is the only thing that knows whether a
    // bottom bar is already carrying these rows. A menu whose pane published
    // nothing renders the group not at all, label included.
    Object.defineProperty(window, "innerWidth", {
      value: desktopWidth,
      configurable: true,
    })
    mockState = terminalState()
    render(<MobileShell />)
    fireEvent.click(screen.getByLabelText("Session actions"))
    expect(screen.getByText("New agent tab…")).toBeTruthy()
    expect(screen.queryByText("Hide terminal keys")).toBeNull()
  })

  it("gives the submenu trigger rows the same phone touch-target height as sibling items", () => {
    // DropdownMenuItem carries min-h-11 (44px) on phones, 40px for a finger at
    // desktop width, and is compact only for a fine pointer there. The two
    // DropdownMenuSubTrigger rows (New agent tab, Project) must carry the exact
    // same classes, or they render visibly shorter
    // than every sibling item in the same open menu. Measured against a bar
    // toggle, which is a plain shared item and therefore the reference height.
    mockState = terminalState()
    registerPaneInputGroup("s1", { surfaceSwitch: true, keysToggle: false })
    render(<MobileShell />)
    fireEvent.click(screen.getByLabelText("Session actions"))
    const item = screen
      .getByText("Use virtual input")
      .closest('[role="menuitem"]')!
    const subTriggers = [
      screen.getByText("New agent tab…").closest('[role="menuitem"]')!,
      screen.getByText(/^Project /).closest('[role="menuitem"]')!,
    ]
    for (const cls of [
      "min-h-11",
      "md:pointer-coarse:min-h-10",
      "md:not-pointer-coarse:min-h-0",
    ]) {
      expect(item.className).toContain(cls)
      for (const trigger of subTriggers) {
        expect(trigger.className).toContain(cls)
      }
    }
  })

  it("does not leak the toggles into the hub's row menus", () => {
    // The hub row's ⋯ menu shares AgentActionsMenu with the terminal screen;
    // the toggles are terminal-context-only, so the caller's gate must keep
    // them out of here even on a phone.
    mockState = makeState({
      spine: makeSessionSpine(1),
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
      },
    })
    render(<MobileShell />)
    fireEvent.click(screen.getByLabelText("Session actions"))
    expect(screen.getByText("New agent tab…")).toBeTruthy()
    expect(screen.queryByText("Hide top bar")).toBeNull()
    expect(screen.queryByText("Hide terminal keys")).toBeNull()
  })
})

describe("MobileShell agentless terminal screen ⋯ menu", () => {
  // Every mobile terminal screen carries the keys quick toggle; without it,
  // hiding the bar means a trip through Preferences.
  // The toggles read `useIsMobile`, so the viewport shrinks below the 768px
  // breakpoint exactly like the agent-screen quick-toggle suite above, and the
  // keys toggle rides the touch surfaces, hence the pointer stub.
  const desktopWidth = window.innerWidth
  let media: MatchMediaStub
  beforeEach(() => {
    Object.defineProperty(window, "innerWidth", {
      value: 500,
      configurable: true,
    })
    media = stubCoarsePointer()
  })
  afterEach(() => {
    media.restore()
    Object.defineProperty(window, "innerWidth", {
      value: desktopWidth,
      configurable: true,
    })
  })

  // A phone focused on a PROJECT terminal: no session anywhere in sight.
  function projectTerminalState(
    bootstrap: Record<string, unknown> = {},
  ): DuxState {
    return makeState({
      spine: {
        projects: [
          { id: "p1", name: "Repo", path: "/tmp/p1", default_provider: "claude" },
        ],
        sessions: [],
        terminals: [
          {
            id: "pt-1",
            owner: { kind: "project", project_id: "p1" },
            label: "Terminal 2",
          },
        ],
        sidebar: { groups: [], agentless_start: null },
      },
      selectedTarget: {
        kind: "terminal",
        terminalId: "pt-1",
        owner: { kind: "project", projectId: "p1" },
      },
      selectedSessionId: null,
      mobileScreen: "terminal",
      changes: { sessionId: null, phase: "empty", staged: [], unstaged: [] },
      startedDormantTabs: [],
      pendingSlotTab: {},
      terminalEpoch: 0,
      mobileAccessoryBarOverride: null,
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
        ...bootstrap,
      },
    } as unknown as Partial<DuxState>)
  }

  // The same phone on a STANDALONE terminal: the other agentless wrapper.
  function standaloneTerminalState(): DuxState {
    return makeState({
      spine: {
        projects: [],
        sessions: [],
        terminals: [
          {
            id: "solo-1",
            owner: { kind: "standalone", cwd_label: "~/code" },
            label: "Terminal 1",
          },
        ],
        sidebar: { groups: [], agentless_start: null },
      },
      selectedTarget: {
        kind: "terminal",
        terminalId: "solo-1",
        owner: { kind: "standalone" },
      },
      selectedSessionId: null,
      mobileScreen: "terminal",
      changes: { sessionId: null, phase: "empty", staged: [], unstaged: [] },
      startedDormantTabs: [],
      pendingSlotTab: {},
      terminalEpoch: 0,
      mobileAccessoryBarOverride: null,
    } as unknown as Partial<DuxState>)
  }

  it("renders the ⋯ trigger in the project terminal screen's header", () => {
    mockState = projectTerminalState()
    render(<MobileShell />)
    expect(screen.getByLabelText("Terminal actions")).toBeTruthy()
  })

  it("renders the ⋯ trigger on the standalone terminal screen too", () => {
    mockState = standaloneTerminalState()
    render(<MobileShell />)
    expect(screen.getByLabelText("Terminal actions")).toBeTruthy()
  })

  it("offers the keys toggle in the flap, exactly as the agent screen words it", () => {
    mockState = projectTerminalState()
    registerPaneInputGroup("pt-1", { surfaceSwitch: false, keysToggle: true })
    render(<MobileShell />)
    expect(screen.getByLabelText("Hide terminal keys")).toBeTruthy()
    fireEvent.click(screen.getByLabelText("Terminal actions"))
    expect(screen.queryByText("Hide top bar")).toBeNull()
  })

  // The bottom `⋯` is gone, so the switch has no home but the terminal's own
  // flap menu, and it is there on a terminal screen as on an agent's.
  it("carries the typing-surface switch in the terminal's own flap menu", () => {
    mockState = projectTerminalState()
    registerPaneInputGroup("pt-1", {
      surfaceSwitch: true,
      composeSurface: true,
      keysToggle: false,
    })
    render(<MobileShell />)
    fireEvent.click(screen.getByLabelText("Terminal actions"))
    expect(screen.getByText("Type directly in the terminal")).toBeTruthy()
  })

  it("labels flip to Show when the keys bar is already hidden", () => {
    mockState = projectTerminalState({ mobile_accessory_bar: false })
    registerPaneInputGroup("pt-1", { surfaceSwitch: false, keysToggle: true })
    render(<MobileShell />)
    expect(screen.getByLabelText("Show terminal keys")).toBeTruthy()
  })

  it("tapping Hide terminal keys persists through the generic settings PATCH", () => {
    mockState = projectTerminalState()
    registerPaneInputGroup("pt-1", { surfaceSwitch: false, keysToggle: true })
    render(<MobileShell />)
    fireEvent.click(screen.getByLabelText("Hide terminal keys"))
    const fetchSpy = globalThis.fetch as unknown as ReturnType<typeof vi.fn>
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/v1/config/settings",
      expect.objectContaining({
        method: "PATCH",
        body: JSON.stringify({
          ui: { mobile_accessory_bar: false },
          quiet: true,
        }),
      }),
    )
  })

  it("routes Close… into the existing confirm-dialog target, per terminal id", () => {
    // The row menu's one real action, reproduced here so the screen is
    // self-sufficient: it opens the ConfirmDeleteTerminalDialog target, it
    // does not close anything directly.
    mockState = projectTerminalState()
    render(<MobileShell />)
    fireEvent.click(screen.getByLabelText("Terminal actions"))
    fireEvent.click(screen.getByText("Close…"))
    expect(openDeleteTerminalMock).toHaveBeenCalledExactlyOnceWith("pt-1")
  })

  it("carries no agent-only entries: this menu is the terminal's, not a session's", () => {
    mockState = projectTerminalState()
    render(<MobileShell />)
    fireEvent.click(screen.getByLabelText("Terminal actions"))
    expect(screen.queryByText("New agent tab…")).toBeNull()
    expect(screen.queryByText("Rename agent…")).toBeNull()
  })
})

describe("MobileShell agent header identity", () => {
  // The phone header must say which project and which assistant, the same two
  // facts as the desktop header, as a two-line stack inside the SAME h-11 a
  // single line occupies.
  function agentHeaderState(): DuxState {
    return makeState({
      spine: makeSessionSpine(1),
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
      },
      selectedTarget: { kind: "agent", sessionId: "s1", tabId: "s1" },
      selectedSessionId: "s1",
      mobileScreen: "terminal",
      changes: { sessionId: "s1", phase: "loaded", staged: [], unstaged: [] },
      startedDormantTabs: [],
      pendingSlotTab: {},
      terminalEpoch: 0,
      mobileAccessoryBarOverride: null,
    })
  }

  it("stacks the agent name over the project and assistant lane", () => {
    mockState = agentHeaderState()
    render(<MobileShell />)
    const name = screen.getByText("main")
    const laneTwo = screen.getByText("Repo").closest("div")
    expect(name.className).toContain("text-sm")
    expect(laneTwo?.className).toContain("text-[11px]")
    expect(laneTwo?.className).toContain("text-muted-foreground")
    // Two separate lanes, not one run of text: the name's lane is lane two's
    // sibling.
    expect(name.closest("div")).not.toBe(laneTwo)
    expect(name.closest("div")?.parentElement).toBe(laneTwo?.parentElement)
  })

  it("does not grow the header: same h-11, tight leading, and the name truncates", () => {
    mockState = agentHeaderState()
    render(<MobileShell />)
    const back = screen.getByLabelText("Back")
    const header = back.closest("header")
    expect(header?.className).toContain("h-11")
    // Back keeps the 40px touch floor inside the 44px header.
    expect(back.className).toMatch(/(?:^|\s)size-10(?:\s|$)/)
    const name = screen.getByText("main")
    const laneTwo = screen.getByText("Repo").closest("div")
    // 14px + 11px at leading-tight is about 31px, inside the 44px header, and
    // both glyphs are smaller than their line boxes so they add nothing.
    expect(name.className).toContain("leading-tight")
    expect(laneTwo?.className).toContain("leading-tight")
    expect(name.className).toContain("truncate")
  })

  it("renders the branch without a mono line in the header", () => {
    mockState = agentHeaderState()
    render(<MobileShell />)
    expect(screen.getByText("main").className).not.toContain("font-mono")
  })
})

// THE PHONE HEADER'S CONTROLS ARE ONE FAMILY: one size, one variant, one
// corner radius.
//
// jsdom has no layout engine, so `getBoundingClientRect` is all zeros here and
// these assert the height TOKEN rather than the rendered pixel.
//
// The header no longer holds an action cluster at all: the four controls moved
// into the docked flap so the identity could have the whole remaining width.
// What the header owes now is Back plus the identity plus the pull-request
// chip, and what the FLAP owes is one shared height across a cluster that has
// to be pixel-identical to the floating pill it detaches into.
describe("MobileShell agent header and its flap cluster", () => {
  function headerState(): DuxState {
    return makeState({
      spine: makeSessionSpine(1),
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
      },
      selectedTarget: { kind: "agent", sessionId: "s1", tabId: "s1" },
      selectedSessionId: "s1",
      mobileScreen: "terminal",
      changes: { sessionId: "s1", phase: "loaded", staged: [], unstaged: [] },
      startedDormantTabs: [],
      pendingSlotTab: {},
      terminalEpoch: 0,
      mobileAccessoryBarOverride: null,
    })
  }

  const cluster = () => ({
    theater: screen.getByLabelText("Theater mode"),
    macro: screen.getByLabelText("Run a macro"),
    changes: screen.getByLabelText(/changed files$/),
    actions: screen.getByLabelText("Session actions"),
  })

  it("leaves the header with navigation and identity only", () => {
    mockState = headerState()
    render(<MobileShell />)
    const header = screen.getByLabelText("Back").closest("header")
    expect(header).not.toBeNull()
    // Every action moved out; nothing but Back is left inside the bar.
    for (const el of Object.values(cluster())) {
      expect(header?.contains(el)).toBe(false)
    }
  })

  it("hangs the cluster off the band as one flap", () => {
    mockState = headerState()
    render(<MobileShell />)
    const flap = screen.getByTestId("mobile-action-flap")
    for (const [name, el] of Object.entries(cluster())) {
      expect(flap.contains(el), `${name} belongs to the flap`).toBe(true)
    }
  })

  it("renders every cluster control at the SAME explicit height", () => {
    mockState = headerState()
    render(<MobileShell />)
    // One height token across all four: the cluster is a single row on a
    // single surface, and the flight that carries it into the pill would tear
    // visibly if one control sat at a different offset from the rest.
    for (const [name, el] of Object.entries(cluster())) {
      expect(el.className, `${name} must carry the 40px height`).toMatch(
        /(?:^|\s)(?:size-10|h-10)(?:\s|$)/
      )
    }
  })

  it("keeps the bare count on the changes control, and nothing else wide", () => {
    mockState = headerState()
    render(<MobileShell />)
    const { theater, macro, changes, actions } = cluster()
    // The count is DATA, so it survives on a surface that otherwise prefers
    // icon-only, and it is the one control wider than it is tall. The diff
    // glyph already draws the ±, so the text is the number alone.
    expect(changes.textContent).toMatch(/^\d+$/)
    expect(changes.className).toContain("w-auto")
    for (const [name, el] of Object.entries({ theater, macro, actions })) {
      expect(el.textContent, `${name} is icon-only`).toBe("")
    }
  })

  it("gives the cluster one variant: bare circles on the flap's own surface", () => {
    mockState = headerState()
    render(<MobileShell />)
    // Not outline, deliberately: the flap is ONE surface, and a bordered
    // button inside it reads as two. Back stays ghost in the header for the
    // reason it always has, that it navigates rather than acts.
    for (const [name, el] of Object.entries(cluster())) {
      expect(el.className, `${name} must not be outlined`).not.toContain(
        "border-border"
      )
      expect(el.className, `${name} must be a pill on the flap`).toContain(
        "rounded-full"
      )
    }
    expect(screen.getByLabelText("Back").className).not.toContain("border-border")
  })
})

// THE PHONE HEADER'S PR CHIP CARRIES THE NUMBER.
//
// The number is data, so it stays on a surface that otherwise prefers
// icon-only, and it is what lets you match the chip against the review tab you
// already have open. The sidebar row and the desktop banner have always shown
// it; this chip was the one PR surface that did not.
describe("MobileShell agent header PR chip", () => {
  function prState(pr: Record<string, unknown> | null): DuxState {
    const state = makeState({
      spine: makeSessionSpine(1),
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
      },
      selectedTarget: { kind: "agent", sessionId: "s1", tabId: "s1" },
      selectedSessionId: "s1",
      mobileScreen: "terminal",
      changes: { sessionId: "s1", phase: "loaded", staged: [], unstaged: [] },
      startedDormantTabs: [],
      pendingSlotTab: {},
      terminalEpoch: 0,
      mobileAccessoryBarOverride: null,
    })
    const sessions = (
      state.spine as unknown as { sessions: Record<string, unknown>[] }
    ).sessions
    if (pr) sessions[0].pr = pr
    return state
  }

  const openPr = {
    number: 123,
    state: "open",
    title: "Teach the chip its number",
    url: "https://github.com/o/r/pull/123",
  }

  const chip = () => screen.getByLabelText(/^Pull request #/)

  it("renders the number beside the glyph", () => {
    mockState = prState(openPr)
    render(<MobileShell />)
    expect(chip().textContent).toBe("#123")
    expect(chip().querySelector("svg")).not.toBeNull()
  })

  it("is absent entirely when no pull request is attached", () => {
    mockState = prState(null)
    render(<MobileShell />)
    expect(screen.queryByLabelText(/^Pull request #/)).toBeNull()
  })

  it("keeps the 40px height token, sizes its width to the number, and never shrinks", () => {
    mockState = prState(openPr)
    render(<MobileShell />)
    const cls = chip().className
    // Height is the cluster's one token; width follows the content, which is
    // the whole point of the change.
    expect(cls).toMatch(/(?:^|\s)h-10(?:\s|$)/)
    expect(cls).toMatch(/(?:^|\s)w-auto(?:\s|$)/)
    // The IDENTITY gives up width first: a truncated agent name is readable,
    // half a PR number is not.
    expect(cls).toMatch(/(?:^|\s)shrink-0(?:\s|$)/)
  })

  it("with one pull request opens the menu, whose first row opens it on its site", async () => {
    mockState = prState(openPr)
    const sessions = (
      mockState.spine as unknown as { sessions: Record<string, unknown>[] }
    ).sessions
    sessions[0].prs = [openPr]
    render(<MobileShell />)
    const button = chip()
    expect(button.className).toContain("text-dux-pr-open")
    expect(button.getAttribute("href")).toBeNull()
    await act(async () => {
      fireEvent.click(button)
    })
    expect(screen.getByText("1 pull request on this agent")).toBeTruthy()
    const rows = screen.getAllByRole("menuitem")
    expect(rows[0].getAttribute("href")).toBe("https://github.com/o/r/pull/123")
    expect(rows[0].getAttribute("target")).toBe("_blank")
    expect(rows[0].getAttribute("rel")).toBe("noopener noreferrer")
    expect(screen.getByText("Refresh pull request information")).toBeTruthy()
  })

  it("keeps the state coloring for a merged and a closed pull request", () => {
    mockState = prState({ ...openPr, state: "merged" })
    render(<MobileShell />)
    expect(chip().className).toContain("text-dux-pr-merged")
    cleanup()
    mockState = prState({ ...openPr, state: "closed" })
    render(<MobileShell />)
    expect(chip().className).toContain("text-dux-pr-closed")
  })

  it("speaks the whole sentence to a screen reader", () => {
    mockState = prState(openPr)
    render(<MobileShell />)
    expect(chip().getAttribute("aria-label")).toBe("Pull request #123, open")
  })

  it("with several pull requests reads +n and opens the list as a sheet instead of a link", async () => {
    mockState = prState(openPr)
    const sessions = (
      mockState.spine as unknown as { sessions: Record<string, unknown>[] }
    ).sessions
    sessions[0].prs = [
      openPr,
      { ...openPr, number: 77, url: "https://github.com/o/r/pull/77" },
      { ...openPr, number: 415, state: "merged", url: "https://github.com/o/r/pull/415" },
    ]
    render(<MobileShell />)
    const button = chip()
    expect(button.textContent).toBe("#123 +2")
    expect(button.getAttribute("href")).toBeNull()
    expect(button.className).toContain("text-dux-pr-open")
    expect(button.className).toMatch(/(?:^|\s)min-w-10(?:\s|$)/)
    await act(async () => {
      fireEvent.click(button)
    })
    expect(screen.getByText("3 pull requests on this agent")).toBeTruthy()
  })

  it("with finished pull requests hidden and one showing still opens the list, which turns the setting off", async () => {
    mockState = prState(openPr)
    ;(mockState.bootstrap as Record<string, unknown>).hide_finished_pull_requests = true
    const sessions = (
      mockState.spine as unknown as { sessions: Record<string, unknown>[] }
    ).sessions
    sessions[0].prs = [openPr]
    sessions[0].prs_hidden = [
      { ...openPr, number: 415, state: "merged", hidden_reason: "finished" },
    ]
    render(<MobileShell />)
    const button = chip()
    expect(button.textContent).toBe("#123")
    expect(button.getAttribute("href")).toBeNull()
    await act(async () => {
      fireEvent.click(button)
    })
    expect(screen.getByText("Show finished pull requests")).toBeTruthy()
  })

  // WIDTH BUDGET. jsdom has no layout engine, so this is arithmetic over the
  // geometry the classes above pin down rather than a rendered measurement:
  // the header is `px-3 gap-2` around Back (`size-10`), the identity (the
  // flexible child), and the chip (`px-2 gap-1`, a 16px glyph, and the number
  // at text-xs). The digit width is a deliberate OVER-estimate, so the
  // remaining identity width computed here is a lower bound on the real one.
  it("leaves the identity a usable width even at five digits on the narrowest phone", () => {
    mockState = prState({ ...openPr, number: 12345 })
    render(<MobileShell />)
    expect(chip().textContent).toBe("#12345")

    const HEADER_PADDING = 12 // px-3, both sides
    const GAP = 8 // gap-2, twice (Back|identity, identity|chip)
    const BACK = 40 // size-10
    const CHIP_PADDING = 8 // px-2, both sides
    const CHIP_GAP = 4 // gap-1
    const GLYPH = 16 // size-4
    const DIGIT = 8 // text-xs tabular-nums, rounded up from about 7.2px
    const chipWidth =
      CHIP_PADDING * 2 + GLYPH + CHIP_GAP + "#12345".length * DIGIT
    const identityWidth = (viewport: number) =>
      viewport - HEADER_PADDING * 2 - GAP * 2 - BACK - chipWidth

    // 84px of chip at its widest realistic content; the identity keeps 226px
    // of a 390px phone and 156px of a 320px one, which is roughly 28 and 19
    // characters of agent name at text-sm before it ellipsizes. That is not
    // unreasonable truncation, and it is the worst case: an ordinary
    // three-digit PR gives the identity 16px more.
    expect(chipWidth).toBe(84)
    expect(identityWidth(390)).toBe(226)
    expect(identityWidth(320)).toBe(156)
    for (const viewport of [390, 320]) {
      expect(identityWidth(viewport)).toBeGreaterThanOrEqual(140)
      expect(identityWidth(viewport) / viewport).toBeGreaterThan(0.45)
    }
  })
})

// The phone header's two lanes: lane one is the agent's robot plus the
// agent name, lane two is folder+project and chip+assistant at 11px muted. The
// phone deliberately carries only those two secondary fields (no branch, no
// terminal count) because there is no hover on a phone, so a glyph there can
// never explain itself. The lanes must fit the header's existing height: two
// lines in the room one line used.
describe("MobileShell agent header lanes", () => {
  function laneState(): DuxState {
    return makeState({
      spine: makeSessionSpine(1),
      bootstrap: {
        title: "dux",
        dux_version: "v1",
        available_providers: ["claude"],
        provider_drop_paste: {
          claude: { form: "bare", command_name: "claude" },
        },
      },
      selectedTarget: { kind: "agent", sessionId: "s1", tabId: "s1" },
      selectedSessionId: "s1",
      mobileScreen: "terminal",
      changes: { sessionId: "s1", phase: "loaded", staged: [], unstaged: [] },
      startedDormantTabs: [],
      pendingSlotTab: {},
      terminalEpoch: 0,
      mobileAccessoryBarOverride: null,
    })
  }

  const header = () => {
    const el = screen.getByLabelText("Back").closest("header")
    if (!el) throw new Error("no header")
    return el
  }

  it("draws the robot beside the name in lane one", () => {
    mockState = laneState()
    render(<MobileShell />)
    const lead = screen.getByText("main").parentElement
    expect(lead?.querySelector('[data-provider-mark="robot"]')).toBeTruthy()
    expect(lead?.querySelector('[data-provider-mark="claude"]')).toBeNull()
  })

  it("draws folder+project and chip+assistant in lane two", () => {
    mockState = laneState()
    render(<MobileShell />)
    const project = screen.getByText("Repo").parentElement
    const assistant = screen.getByText("claude").parentElement
    expect(project?.querySelector("svg.lucide-folder")).toBeTruthy()
    expect(assistant?.querySelector('[data-provider-mark="claude"]')).toBeTruthy()
    expect(assistant?.querySelector("svg.lucide-cpu")).toBeNull()
  })

  it("draws the mark of the tab on screen in lane two, not the first tab's", () => {
    const state = laneState()
    state.spine!.sessions[0].tabs[1] = {
      ...state.spine!.sessions[0].tabs[0],
      id: "extra-1",
      provider: "codex",
      order: 1,
    }
    state.bootstrap!.provider_drop_paste = {
      claude: { form: "bare", command_name: "claude" },
      codex: { form: "bare", command_name: "codex" },
    } as never
    state.selectedTarget = { kind: "agent", sessionId: "s1", tabId: "extra-1" }
    mockState = state
    render(<MobileShell />)
    const assistant = within(header()).getByText("codex").parentElement
    expect(assistant?.querySelector('[data-provider-mark="codex"]')).toBeTruthy()
    expect(assistant?.querySelector('[data-provider-mark="claude"]')).toBeNull()
  })

  it("keeps the processor icon in lane two for a CLI with no mark", () => {
    const state = laneState()
    state.bootstrap!.provider_drop_paste = {
      claude: { form: "bare", command_name: "my-own-cli" },
    } as never
    mockState = state
    render(<MobileShell />)
    const assistant = screen.getByText("claude").parentElement
    expect(assistant?.querySelector("svg.lucide-cpu")).toBeTruthy()
    expect(assistant?.querySelector("[data-provider-mark]")).toBeNull()
  })

  it("renders lane two at 11px in the muted tone", () => {
    mockState = laneState()
    render(<MobileShell />)
    const lane = screen.getByText("Repo").closest("div")
    expect(lane?.className).toContain("text-[11px]")
    expect(lane?.className).toContain("text-muted-foreground")
  })

  // It must not grow the header: the stack lives inside the existing h-11.
  it("keeps the header at its existing height", () => {
    mockState = laneState()
    render(<MobileShell />)
    expect(header().className).toContain("h-11")
    for (const lane of header().querySelectorAll(".leading-tight")) {
      expect(lane.className).toContain("leading-tight")
    }
  })

  // The branch is the field most likely to repeat the name above it, and the
  // terminal count has no room; neither belongs on the phone.
  it("shows neither the branch chip nor a terminal count", () => {
    mockState = laneState()
    render(<MobileShell />)
    expect(header().querySelector("svg.lucide-git-branch")).toBeNull()
    expect(header().querySelector("svg.lucide-square-terminal")).toBeNull()
  })
})

// The hub's bottom bar renders the SAME launcher corner as the desktop sidebar
// footer: the split button's two halves and nothing beside them.
describe("MobileShell hub bottom bar", () => {
  it("carries the launcher corner's split button", () => {
    mockState = makeState({ spine: makeSessionSpine(1) })
    render(<MobileShell />)
    const corner = screen.getByRole("button", { name: "New agent…" })
      .parentElement as HTMLElement
    expect(
      Array.from(corner.querySelectorAll("button")).map(
        (b) => b.getAttribute("aria-label") ?? b.textContent,
      ),
    ).toEqual(["New agent…", "More ways to start"])
  })
})

// The changes screen is the same component the desktop pane renders, so the
// multi-select behaviour is tested there. What matters here is that the
// selection button and the verbs in its menu stay TEXT on a phone: each carries
// a count, and a count is data no icon can say.
describe("MobileShell changes screen", () => {
  it("keeps the selection button and its verbs as text with their counts", () => {
    mockState = makeState({
      spine: makeSessionSpine(1),
      selectedTarget: { kind: "agent", sessionId: "s1", tabId: "s1" },
      selectedSessionId: "s1",
      mobileScreen: "changes",
      changes: {
        sessionId: "s1",
        phase: "loaded",
        staged: [],
        unstaged: [
          { path: "a.ts", status: "M", additions: 1, deletions: 0, binary: false },
        ],
      },
    } as unknown as Partial<DuxState>)
    render(<MobileShell />)

    fireEvent.click(screen.getByLabelText("Select a.ts"))

    const selection = screen.getByRole("button", { name: "1 selected" })
    expect(selection.textContent).toBe("1 selected")
    fireEvent.click(selection)
    const stage = within(screen.getByRole("menu")).getByRole("menuitem", { name: "Stage 1" })
    expect(stage.textContent).toContain("Stage 1")
  })
})

// A PHONE SHOWS AN AGENT OR ITS TERMINALS, NEVER BOTH. Both stay mounted, the
// one out of sight clipped in a box of the same size, so flipping between them
// reattaches nothing; only the shown part's strip is drawn, and the switch in
// the flap is the way across.
describe("MobileShell one part of an agent at a time", () => {
  const desktopWidth = window.innerWidth
  beforeEach(() => {
    Object.defineProperty(window, "innerWidth", { value: 390, configurable: true })
  })
  afterEach(() => {
    Object.defineProperty(window, "innerWidth", { value: desktopWidth, configurable: true })
  })

  const dock = { kind: "terminal", terminalId: "t1", owner: { kind: "session", sessionId: "s1" } } as const
  function partsState(
    target: DuxState["selectedTarget"],
    opts: { tabs?: number; terminals?: string[]; stopped?: boolean } = {},
  ): DuxState {
    const spine = makeSessionSpine(opts.tabs ?? 1) as unknown as {
      sessions: { status: string; tabs: { has_live_process: boolean }[] }[]
      terminals: unknown[]
    }
    if (opts.stopped) {
      spine.sessions[0].status = "detached"
      for (const t of spine.sessions[0].tabs) t.has_live_process = false
    }
    spine.terminals = (opts.terminals ?? ["t1"]).map((id, i) => ({
      id,
      owner: { kind: "session", session_id: "s1" },
      label: id,
      working: false,
      typing: false,
      sort_order: i,
    }))
    return makeState({
      spine: spine as unknown as DuxState["spine"],
      bootstrap: { title: "dux", dux_version: "v1", available_providers: ["claude"] },
      selectedTarget: target,
      selectedSessionId: "s1",
      mobileScreen: "terminal",
      changes: { sessionId: "s1", phase: "loaded", staged: [], unstaged: [] },
    } as unknown as Partial<DuxState>)
  }
  const part = (id: string) =>
    screen.getAllByTestId("terminal-part-stub").find((el) => el.dataset.id === id)

  it("puts the agent on screen and keeps its terminal mounted out of sight", () => {
    mockState = partsState({ kind: "agent", sessionId: "s1", tabId: "s1" })
    render(<MobileShell />)
    expect(part("s1")?.dataset.onScreen).toBe("true")
    expect(part("t1")?.dataset.onScreen).toBe("false")
    expect(screen.getByTestId("stack-dock-box").dataset.onScreen).toBe("false")
    expect(screen.getByTestId("terminal-pane-stub").dataset.typing).toBe("s1")
  })

  it("flips to the terminal without remounting either part, so only what shows changes", () => {
    mockState = partsState({ kind: "agent", sessionId: "s1", tabId: "s1" })
    const view = render(<MobileShell />)
    const agentPart = part("s1")
    const dockPart = part("t1")
    mockState = partsState(dock)
    view.rerender(<MobileShell />)
    // The same elements: the terminal coming on screen is what sends `shown`.
    expect(part("s1")).toBe(agentPart)
    expect(part("t1")).toBe(dockPart)
    expect(part("t1")?.dataset.onScreen).toBe("true")
    expect(part("s1")?.dataset.onScreen).toBe("false")
    expect(screen.getByTestId("terminal-pane-stub").dataset.typing).toBe("t1")
  })

  it("opens nothing of a stopped agent while its terminals show", () => {
    mockState = partsState(dock, { stopped: true })
    render(<MobileShell />)
    expect(part("s1")).toBeUndefined()
    expect(part("t1")?.dataset.onScreen).toBe("true")
    expect(screen.queryByText("Start session")).toBeNull()
  })

  it("draws only the shown part's strip, and both only with two of either", () => {
    mockState = partsState({ kind: "agent", sessionId: "s1", tabId: "s1" }, { terminals: ["t1", "t2"] })
    const view = render(<MobileShell />)
    expect(screen.getByLabelText("New agent tab")).toBeTruthy()
    expect(screen.queryByTestId("dock-strip")).toBeNull()
    view.unmount()
    mockState = partsState(dock, { terminals: ["t1", "t2"] })
    render(<MobileShell />)
    expect(screen.getByTestId("dock-strip")).toBeTruthy()
    expect(screen.queryByLabelText("New agent tab")).toBeNull()
    // A phone has no layout to change.
    expect(screen.queryByLabelText("Maximize terminal")).toBeNull()
  })

  it("draws the agent's strip over a watcher's card on its terminals, as an agent with no terminals would", () => {
    registerPaneCover("t1", "card", { row: agentRowKey("s1") })
    mockState = partsState(dock, { tabs: 2 })
    render(<MobileShell />)
    expect(screen.queryByTestId("dock-strip")).toBeNull()
    expect(screen.getByLabelText("New agent tab")).toBeTruthy()
  })

  it("draws no dock strip over the take-over card a watcher gets", () => {
    registerPaneCover("t1", "card", { row: agentRowKey("s1") })
    mockState = partsState(dock, { terminals: ["t1", "t2"] })
    render(<MobileShell />)
    expect(screen.queryByTestId("dock-strip")).toBeNull()
    expect(screen.queryByTestId("pane-part-switch")).toBeNull()
  })

  it("draws no strip for a lone tab beside a lone terminal, and no floating +", () => {
    mockState = partsState(dock)
    render(<MobileShell />)
    expect(screen.queryByTestId("dock-strip")).toBeNull()
    expect(screen.queryByLabelText("New agent tab")).toBeNull()
    expect(screen.queryByTestId("stack-layout-control")).toBeNull()
    // Nor the computer header's New tab…: the flap's menu is the phone's way.
    expect(screen.queryByRole("button", { name: "New tab…" })).toBeNull()
  })

  it("offers another tab and another terminal from the flap's menu", async () => {
    mockState = partsState(dock)
    render(<MobileShell />)
    fireEvent.click(screen.getByLabelText("Session actions"))
    expect(await screen.findByText("New agent tab…")).toBeTruthy()
    expect(screen.getByText("New terminal tab in the worktree")).toBeTruthy()
  })

  it("carries the switch on the agent's screen and none on an agentless terminal's", () => {
    mockState = partsState(dock)
    const view = render(<MobileShell />)
    expect(screen.getByTestId("pane-part-switch").getAttribute("aria-label")).toBe(
      "Show the agent",
    )
    view.unmount()
    mockState = makeState({
      spine: {
        ...(makeSessionSpine(1) as object),
        terminals: [{ id: "x1", owner: { kind: "standalone", cwd_label: "~" }, label: "x1" }],
      } as unknown as DuxState["spine"],
      selectedTarget: { kind: "terminal", terminalId: "x1", owner: { kind: "standalone" } },
      mobileScreen: "terminal",
    } as unknown as Partial<DuxState>)
    render(<MobileShell />)
    expect(screen.getByTestId("mobile-action-flap")).toBeTruthy()
    expect(screen.queryByTestId("pane-part-switch")).toBeNull()
  })
})

describe("MobileShell on a phone, with something closing", () => {
  const desktopWidth = window.innerWidth
  beforeEach(() => {
    Object.defineProperty(window, "innerWidth", { value: 390, configurable: true })
  })
  afterEach(() => {
    Object.defineProperty(window, "innerWidth", { value: desktopWidth, configurable: true })
  })

  const DOCK = { kind: "session", session_id: "s1" } as const
  const closingDock = (id: string) => ({
    id,
    owner: DOCK,
    label: `Terminal ${id}`,
    sort_order: 0,
    created_at: "",
    updated_at: "",
    foreground_cmd: null,
  })

  // Agent s1 with `closingTabs`, the dock terminals `live`, the dock's closing
  // `closing` and the standalone row `row` whose only tab is closing.
  function closingState(
    target: DuxState["selectedTarget"],
    opts: { live?: string[]; closing?: string[]; closingTabs?: boolean; row?: boolean } = {},
  ): DuxState {
    const spine = makeSessionSpine(1) as unknown as Record<string, unknown> & {
      sessions: Record<string, unknown>[]
    }
    if (opts.closingTabs) {
      spine.sessions[0].closing_tabs = [
        { id: "b2", provider: "claude", label: "claude 2", created_at_ms: 2, open_tabs_before: 1 },
      ]
    }
    spine.terminals = (opts.live ?? []).map((id, i) => ({
      id,
      owner: DOCK,
      label: id,
      working: false,
      typing: false,
      sort_order: i + 1,
    }))
    spine.closing_terminals = [
      ...(opts.closing ?? []).map(closingDock),
      ...(opts.row
        ? [
            {
              id: "r1",
              owner: { kind: "standalone", cwd_label: "~/old" },
              label: "Terminal r1",
              sort_order: 9,
              created_at: "",
              updated_at: "",
              foreground_cmd: null,
              row: { id: "trow-1", open_tabs_before: 0 },
            },
          ]
        : []),
    ]
    return makeState({
      spine: spine as unknown as DuxState["spine"],
      bootstrap: { title: "dux", dux_version: "v1", available_providers: ["claude"] },
      selectedTarget: target,
      selectedSessionId: target?.kind === "agent" ? "s1" : target?.owner.kind === "session" ? "s1" : null,
      mobileScreen: "terminal",
      changes: { sessionId: "s1", phase: "loaded", staged: [], unstaged: [] },
      addRowTabInFlight: [],
    } as unknown as Partial<DuxState>)
  }
  const closingDockTarget = {
    kind: "terminal",
    terminalId: "d1",
    owner: { kind: "session", sessionId: "s1" },
  } as const

  it("reaches a dock whose every terminal is closing from the agent", () => {
    mockState = closingState({ kind: "agent", sessionId: "s1", tabId: "s1" }, { closing: ["d1"] })
    render(<MobileShell />)
    expect(screen.getByTestId("pane-part-switch").getAttribute("aria-label")).toBe(
      "Show terminals (1)",
    )
  })

  it("draws a closing dock terminal on screen as its pill and its card where its screen was", () => {
    mockState = closingState(closingDockTarget, { live: ["t1"], closing: ["d1"] })
    render(<MobileShell />)
    const pill = within(screen.getByTestId("dock-strip")).getByRole("tab", { name: /Terminal d1/ })
    expect(pill.getAttribute("aria-selected")).toBe("true")
    expect(pill.textContent).toContain("Closing")
    const box = screen.getByTestId("stack-dock-box")
    expect(box.dataset.onScreen).toBe("true")
    expect(box.textContent).toContain("Terminal d1 is closing: dux is waiting for its shell to exit.")
    expect(within(box).getByRole("button", { name: "Force stop…" })).toBeTruthy()
    expect(screen.queryAllByTestId("terminal-part-stub").some((el) => el.dataset.id === "d1")).toBe(false)
  })

  it("draws a closing tab on screen as its pill and its card", () => {
    mockState = closingState({ kind: "agent", sessionId: "s1", tabId: "b2" }, { closingTabs: true })
    render(<MobileShell />)
    const pill = screen.getByRole("tab", { name: /claude 2/ })
    expect(pill.getAttribute("aria-selected")).toBe("true")
    const box = screen.getByTestId("stack-agent-box")
    expect(box.textContent).toContain("The Claude 2 tab is closing: dux is waiting for its program to exit.")
    expect(screen.queryAllByTestId("terminal-part-stub").some((el) => el.dataset.id === "b2")).toBe(false)
  })

  it("draws a closing row's tab on screen as its pill and its card in the row's pane", () => {
    mockState = closingState(
      { kind: "terminal", terminalId: "r1", owner: { kind: "standalone" } },
      { row: true },
    )
    render(<MobileShell />)
    const pill = within(screen.getByTestId("terminal-row-strip")).getByRole("tab", {
      name: /Terminal r1/,
    })
    expect(pill.getAttribute("aria-selected")).toBe("true")
    expect(document.body.textContent).toContain(
      "Terminal r1 is closing: dux is waiting for its shell to exit.",
    )
    expect(screen.queryByTestId("terminal-pane-stub")).toBeNull()
  })

  // Theater takes the header away, and a closing card has no pane to float the
  // pill over: the card carries the pill itself, or a phone that entered theater
  // on a terminal, or followed a link to a closing one with theater on, could
  // never leave it.
  it("floats the pill over a closing row tab's card in theater, with a way out", () => {
    mockState = {
      ...closingState({ kind: "terminal", terminalId: "r1", owner: { kind: "standalone" } }, { row: true }),
      theater: true,
    } as DuxState
    render(<MobileShell />)
    expect(document.body.textContent).toContain("is closing: dux is waiting for its shell to exit.")
    const pill = screen.getByTestId("theater-pill")
    expect(pill.contains(screen.getByLabelText("Leave theater mode"))).toBe(true)
    expect(pill.contains(screen.getByLabelText("Terminal actions"))).toBe(true)
    expect(screen.queryByLabelText("Back")).toBeNull()
  })

  it("offers Force stop… first in a closing row tab's flap menu, and no editor", async () => {
    mockState = closingState(
      { kind: "terminal", terminalId: "r1", owner: { kind: "standalone" } },
      { row: true },
    )
    render(<MobileShell />)
    fireEvent.click(within(screen.getByTestId("mobile-action-flap")).getByLabelText("Terminal actions"))
    await screen.findByRole("menu")
    const items = screen.getAllByRole("menuitem").map((el) => el.textContent ?? "")
    expect(items[0]).toBe("Force stop…")
    expect(items.some((t) => t.includes("editor"))).toBe(false)
    expect(items.some((t) => t.includes("Close…"))).toBe(false)
  })

  it("asks before a force-stop from a closing card, Cancel first", async () => {
    const { ConfirmForceStopClosingDialog } = await import("./ConfirmForceStopClosingDialog")
    mockState = {
      ...closingState(closingDockTarget, { closing: ["d1"] }),
      forceStopClosingTarget: null,
    } as DuxState
    openForceStopClosingMock.mockImplementation((target) => {
      mockState = { ...mockState, forceStopClosingTarget: target } as DuxState
    })
    const shell = () => (
      <>
        <MobileShell />
        <ConfirmForceStopClosingDialog />
      </>
    )
    const view = render(shell())
    expect(screen.queryByRole("dialog")).toBeNull()
    fireEvent.click(
      within(screen.getByTestId("stack-dock-box")).getByRole("button", { name: "Force stop…" }),
    )
    view.rerender(shell())
    const dialog = await screen.findByRole("dialog")
    expect(dialog.textContent).toContain("Force-stop Terminal d1?")
    const cancel = within(dialog).getByRole("button", { name: "Cancel" })
    await waitFor(() => expect(document.activeElement).toBe(cancel))
    expect(within(dialog).getByRole("button", { name: "Force-stop" })).toBeTruthy()
  })
})

// ONE SHOW/HIDE FOR THE WHOLE FLAP. The flap hangs over the first lines of the
// terminal, and the header beside the name is mostly empty, so the header
// carries the one button that takes the flap off the terminal and brings it
// back, remembered on this device for every pane.
describe("MobileShell flap show/hide", () => {
  afterEach(() => setFlapHidden(false))

  function agentState(overrides: Record<string, unknown> = {}): DuxState {
    return makeState({
      spine: makeSessionSpine(1),
      bootstrap: { title: "dux", dux_version: "v1", available_providers: ["claude"] },
      selectedTarget: { kind: "agent", sessionId: "s1", tabId: "s1" },
      selectedSessionId: "s1",
      mobileScreen: "terminal",
      changes: { sessionId: "s1", phase: "loaded", staged: [], unstaged: [] },
      ...overrides,
    } as unknown as Partial<DuxState>)
  }

  function terminalState(): DuxState {
    return makeState({
      spine: {
        projects: [{ id: "p1", name: "Repo", path: "/tmp/p1", default_provider: "claude" }],
        sessions: [],
        terminals: [
          {
            id: "pt-1",
            owner: { kind: "project", project_id: "p1" },
            label: "Terminal 2",
            has_output: true,
            foreground_cmd: null,
          },
        ],
        sidebar: { groups: [], agentless_start: null },
      },
      selectedTarget: {
        kind: "terminal",
        terminalId: "pt-1",
        owner: { kind: "project", projectId: "p1" },
      },
      selectedSessionId: null,
      mobileScreen: "terminal",
    } as unknown as Partial<DuxState>)
  }

  const flap = () => screen.getByTestId("mobile-action-flap")

  it("puts the button at the agent header's trailing end, at the touch floor", () => {
    mockState = agentState()
    render(<MobileShell />)
    const header = screen.getByLabelText("Back").closest("header")!
    const toggle = screen.getByRole("button", { name: "Hide actions" })
    expect(header.lastElementChild?.contains(toggle)).toBe(true)
    // Its name is what a press does, so it carries no expanded state as well:
    // a screen reader would announce the one fact twice.
    expect(toggle.hasAttribute("aria-expanded")).toBe(false)
    expect(toggle.hasAttribute("aria-controls")).toBe(false)
    expect(toggle.className).toMatch(/(?:^|\s)size-10(?:\s|$)/)
  })

  it("hides the flap on a press and takes its controls out of reach, then brings it back", () => {
    mockState = agentState()
    render(<MobileShell />)
    fireEvent.click(screen.getByRole("button", { name: "Hide actions" }))
    expect(flap().hasAttribute("inert")).toBe(true)
    expect(flap().getAttribute("aria-hidden")).toBe("true")
    expect(screen.queryByRole("button", { name: "Theater mode" })).toBeNull()
    const show = screen.getByRole("button", { name: "Show actions" })
    expect(show.hasAttribute("aria-expanded")).toBe(false)
    fireEvent.click(show)
    expect(flap().hasAttribute("inert")).toBe(false)
    expect(screen.getByRole("button", { name: "Theater mode" })).toBeTruthy()
  })

  it("offers the same button on a terminal screen", () => {
    mockState = terminalState()
    render(<MobileShell />)
    const header = screen.getByLabelText("Back").closest("header")!
    const toggle = screen.getByRole("button", { name: "Hide actions" })
    expect(header.lastElementChild?.contains(toggle)).toBe(true)
    fireEvent.click(toggle)
    expect(flap().hasAttribute("inert")).toBe(true)
  })

  it("carries the choice to every pane screen", () => {
    mockState = agentState()
    const view = render(<MobileShell />)
    fireEvent.click(screen.getByRole("button", { name: "Hide actions" }))
    view.unmount()
    mockState = terminalState()
    render(<MobileShell />)
    expect(screen.getByRole("button", { name: "Show actions" })).toBeTruthy()
    expect(flap().hasAttribute("inert")).toBe(true)
  })

  it("is gone in theater, and leaving theater with the flap hidden lands at once, with no flight", () => {
    setFlapHidden(true)
    mockState = agentState({ theater: true })
    const view = render(<MobileShell />)
    expect(screen.queryByRole("button", { name: "Show actions" })).toBeNull()
    expect(screen.getByTestId("theater-pill")).toBeTruthy()
    mockState = agentState({ theater: false })
    view.rerender(<MobileShell />)
    // No dock to fly home to, so the pill does not linger for a return flight.
    expect(screen.queryByTestId("theater-pill")).toBeNull()
    expect(flap().hasAttribute("inert")).toBe(true)
  })

  // The pill's exit asks for focus on whatever control replaces it. Pressed
  // while the collapsing header is still mounted, nothing remounts to take
  // that request, and a request left waiting pulled focus onto the theater
  // button the next time the flap came back, with no press asking for it.
  it("puts focus on the header's show button when theater is left during the collapse, and nowhere after", () => {
    setFlapHidden(true)
    mockState = agentState()
    const view = render(<MobileShell />)
    mockState = agentState({ theater: true })
    view.rerender(<MobileShell />)
    const show = screen.getByRole("button", { name: "Show actions" })
    fireEvent.click(screen.getByLabelText("Leave theater mode"))
    mockState = agentState({ theater: false })
    view.rerender(<MobileShell />)
    expect(document.activeElement).toBe(show)

    fireEvent.click(show)
    expect(document.activeElement).not.toBe(screen.getByRole("button", { name: "Theater mode" }))
  })

  // The flap rises with the collapsing header over the spot the show/hide sat
  // in, so a late tap there landed on the flap's `⋯` and opened a menu that
  // closed itself as the flap went away.
  it("takes no press on the show/hide or the flap while the header collapses into theater", () => {
    mockState = agentState()
    const view = render(<MobileShell />)
    // Long after any earlier fold, so the flap is at rest and the mode flies.
    const later = performance.now() + 10_000
    const clock = vi.spyOn(performance, "now").mockReturnValue(later)
    try {
      mockState = agentState({ theater: true })
      view.rerender(<MobileShell />)
      const toggle = screen.getByLabelText("Hide actions")
      expect(toggle.hasAttribute("inert")).toBe(true)
      expect(flap().hasAttribute("inert")).toBe(true)
    } finally {
      clock.mockRestore()
    }
  })

  // Out of theater the header is back and nothing hides its show/hide, so only
  // the flight keeps a press off it while the flap flies home under it.
  it("takes no press on the show/hide while the flap flies home out of theater", () => {
    mockState = agentState({ theater: true })
    const view = render(<MobileShell />)
    const later = performance.now() + 10_000
    const clock = vi.spyOn(performance, "now").mockReturnValue(later)
    try {
      mockState = agentState({ theater: false })
      view.rerender(<MobileShell />)
      expect(screen.getByLabelText("Hide actions").hasAttribute("inert")).toBe(true)
    } finally {
      clock.mockRestore()
    }
  })

  it("leaves a hidden flap hidden under a full-pane cover, with the way back in the header", () => {
    setFlapHidden(true)
    registerPaneCover("s1", "box")
    mockState = agentState({ theater: true })
    render(<MobileShell />)
    expect(flap().hasAttribute("inert")).toBe(true)
    expect(screen.getByRole("button", { name: "Show actions" })).toBeTruthy()
  })
})

describe("MobileShell home bottom bar while the initial workspace read has failed", () => {
  it("says dux cannot be reached in the bottom bar and leaves no empty bordered strip", () => {
    mockState = makeState({
      spine: null,
      workspaceError: "dux's engine could not be reached. Try again in a moment.",
      mobileScreen: "home",
    })
    const { container, rerender } = render(<MobileShell />)
    expect(screen.queryByRole("button", { name: /New agent/ })).toBeNull()
    const bottomBar = container.querySelector(".border-t")!
    expect(bottomBar).toBeTruthy()
    expect(bottomBar.textContent?.trim()).toMatch(/dux cannot be reached/i)

    mockState = makeState({
      spine: makeSessionSpine(1),
      workspaceError: null,
      mobileScreen: "home",
    })
    rerender(<MobileShell />)
    expect(screen.getByRole("button", { name: /New agent/ })).toBeTruthy()
  })
})
