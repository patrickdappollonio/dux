// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react"

import type { DuxState } from "@/lib/store"
import type { AgentTabView, SessionView } from "@/lib/types"
import {
  registerAttachCapability,
  resetAttachCapabilities,
} from "@/lib/attachRegistry"
import {
  registerPaneInputGroup,
  resetPaneInputGroups,
} from "@/lib/paneInputGroup"
import { registerPaneSelectMode, resetPaneSelectModes } from "@/lib/paneSelectMode"

let mockState: DuxState
const exitTheaterMock = vi.fn()
// The pill's own way out is the cluster's theater TOGGLE, which is the one
// control the flap and the pill share; the menu's way out is still the shared
// exit item. Both are mocked so a test can say which of the two it pressed.
const toggleTheaterMock = vi.fn()
const selectTabMock = vi.fn()
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => mockState,
    exitTheater: (...a: unknown[]) => exitTheaterMock(...a),
    toggleTheater: (...a: unknown[]) => toggleTheaterMock(...a),
    selectTab: (...a: unknown[]) => selectTabMock(...a),
  }
})

const claimHintMock = vi.fn<(hint: string) => Promise<boolean>>()
vi.mock("@/lib/hintsApi", () => ({ hintsApi: { claim: (hint: string) => claimHintMock(hint) } }))
const notifyInfoMock = vi.fn()
vi.mock("@/lib/notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/notify")>()
  return { ...actual, notifyInfo: (...a: unknown[]) => notifyInfoMock(...a) }
})

// jsdom has no ResizeObserver, and the pill watches its surface with one. The
// stub keeps every construction so a test can play a rotation.
const resizeCallbacks: Array<(entries: unknown[], observer: unknown) => void> = []

// Every observer in the tree gets the notification a real resize would deliver,
// the tooltip's positioner included, so the entries have to look real enough
// for a library that reads them. WHICH BOX resized is part of the notification:
// the pill watches two, and only the surface changing shape ends a live drag.
function playResize(target: Element = surfaceElement()) {
  const entry = { contentRect: { width: 0, height: 0 }, target }
  resizeCallbacks.forEach((cb) => cb([entry], {}))
}

/// The pill's own box changed (e.g. the grip slot opening or closing).
function playPillResize() {
  playResize(screen.getByTestId("theater-pill"))
}

/// The surface the pill floats over IS its offset parent, by construction.
function surfaceElement(): Element {
  return screen.getByTestId("theater-pill").parentElement ?? document.body
}

function installBootStubs() {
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
  resizeCallbacks.length = 0
  vi.stubGlobal(
    "ResizeObserver",
    class {
      constructor(cb: (entries: unknown[], observer: unknown) => void) {
        resizeCallbacks.push(cb)
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  )
}
installBootStubs()
const { TheaterPill } = await import("./TheaterPill")
const { appMenuModel } = await import("@/lib/appMenu")
const { forgetHintsAskedThisPage } = await import("@/lib/teachingHints")
const {
  PILL_GRIPLESS_CLASS,
  THEATER_PILL_GRIP_SLOT_PX,
  THEATER_PILL_GRIP_W_PX,
  THEATER_PILL_NUDGE_PX,
  THEATER_PILL_POSITION_KEY,
  THEATER_PILL_ROW_GAP_PX,
} = await import("@/lib/theaterPill")
const {
  FLAP_FILL_VAR,
  FLIGHT_CARRY_MS,
  FLIGHT_EASE,
  FLIGHT_TRAVEL_MS,
  flightEaseProgress,
  registerFlapElement,
} = await import("@/lib/theaterFlight")
type FlightPhase = import("@/lib/theaterFlight").FlightPhase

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

function session(tabs: AgentTabView[]): SessionView {
  return {
    id: "s1",
    slot_tab_id: "s1",
    provider: "claude",
    workspace: {
      kind: "managed",
      project_id: "p1",
      branch_name: "",
      initial_branch: "",
      branch_provenance: "created",
      source_branch: "",
      worktree_path: "",
    },
    tabs,
  } as unknown as SessionView
}

// The pill measures itself and the surface it floats over, and jsdom lays
// nothing out. One rect stub answers for both: the pill's own box by its test
// id, everything else (its parent, which IS the surface) the pane.
const PILL_BOX = { left: 0, top: 0, width: 200, height: 48 }
// Mutable because the pill's width changes (e.g. grip slot opening), and jsdom
// lays nothing out: a test plays that growth here.
let pillBox = PILL_BOX
let surfaceBox = { left: 0, top: 0, width: 800, height: 600 }
// The docked flap the flight measures. It is not in the pill's tree (the flap is
// a sibling of the pane), so it carries its own test id and answers here.
let flapBox = { left: 0, top: 0, width: 200, height: 48 }
const realRect = Element.prototype.getBoundingClientRect

function rect(box: { left: number; top: number; width: number; height: number }) {
  return {
    x: box.left,
    y: box.top,
    top: box.top,
    left: box.left,
    right: box.left + box.width,
    bottom: box.top + box.height,
    width: box.width,
    height: box.height,
    toJSON: () => ({}),
  } as DOMRect
}

// WHERE AN UNPLACED BOX FALLS. A real browser does not hold an absolutely
// positioned element wherever it last was when the inline insets are taken off
// it: the box drops to wherever static layout puts it, which for the pill's
// overlay is the top-left corner. A stub that answered with the pill's placed
// coordinates whether or not they were on the element could not tell a
// measurement of the real pill from a measurement of that corner, which is
// exactly the difference the return flight got wrong.
const PILL_UNPLACED = { left: 4, top: 6 }

/// The pill's box, DERIVED from what is actually on the element.
function pillRect(el: HTMLElement): DOMRect {
  const placed = el.style.left !== "" && el.style.top !== ""
  return rect({
    left: placed ? Number.parseFloat(el.style.left) : PILL_UNPLACED.left,
    top: placed ? Number.parseFloat(el.style.top) : PILL_UNPLACED.top,
    width: pillBox.width,
    height: pillBox.height,
  })
}

// How much of the grip slot the grip takes up, read the way the pill reads it:
// from the grip's left edge to the next control's. Collapsed under the gripless
// class and open otherwise, unless a test plays a frame of the slot opening.
let gripOccupied: number | null = null
const GRIP_LEFT = 10

function slotOccupied(el: Element): number {
  if (gripOccupied !== null) return gripOccupied
  const box = el.closest('[data-testid="theater-pill"]')
  return box?.classList.contains(PILL_GRIPLESS_CLASS)
    ? 0
    : THEATER_PILL_GRIP_SLOT_PX
}

function stubRects() {
  Element.prototype.getBoundingClientRect = function (this: Element) {
    const id = this instanceof HTMLElement ? this.dataset.testid : undefined
    if (id === "theater-pill") return pillRect(this as HTMLElement)
    if (id === "theater-pill-grip") {
      return rect({ left: GRIP_LEFT, top: 0, width: 0, height: 40 })
    }
    if (id === "pane-theater-toggle" && this.closest('[data-testid="theater-pill"]')) {
      return rect({ left: GRIP_LEFT + slotOccupied(this), top: 0, width: 40, height: 40 })
    }
    if (id === "flap-dock") return rect(flapBox)
    return rect(surfaceBox)
  }
}

beforeEach(() => {
  installBootStubs()
  exitTheaterMock.mockReset()
  toggleTheaterMock.mockReset()
  selectTabMock.mockReset()
  notifyInfoMock.mockReset()
  claimHintMock.mockReset().mockResolvedValue(true)
  forgetHintsAskedThisPage()
  surfaceBox = { left: 0, top: 0, width: 800, height: 600 }
  pillBox = PILL_BOX
  flapBox = { left: 0, top: 0, width: 200, height: 48 }
  gripOccupied = null
  stubRects()
  // THE PILL ONLY EXISTS IN THEATER, so the state it is rendered against says
  // so: its menu's way out is the shared item, which is present exactly while
  // the mode is on.
  // The terminal it floats over is listed, so its Close… has something to
  // confirm.
  mockState = {
    bootstrap: null,
    theater: true,
    spine: {
      projects: [],
      sessions: [],
      terminals: [{ id: "tm1", owner: { kind: "standalone" } }],
    },
  } as unknown as DuxState
})

afterEach(() => {
  cleanup()
  resetPaneInputGroups()
  resetPaneSelectModes()
  resetAttachCapabilities()
  vi.unstubAllGlobals()
  Element.prototype.getBoundingClientRect = realRect
})

const agentTarget = { kind: "agent" as const, sessionId: "s1", tabId: "s1" }
const terminalTarget = {
  kind: "terminal" as const,
  terminalId: "tm1",
  owner: { kind: "standalone" as const },
}

describe("the app menu the pill carries", () => {
  // THEATER TAKES EVERY OTHER ANCHOR AWAY. On a computer the mode unmounts the
  // sidebar (the launcher corner with it) and the header (the cog with
  // it), and on a phone the top bar; without this trigger Preferences, New
  // agent and every other global action are unreachable for the duration,
  // against the "exactly one surface-scoped `⋯` on screen" rule.
  const settle = () => new Promise((r) => setTimeout(r, 40))

  async function openMenu() {
    fireEvent.click(screen.getByRole("button", { name: "Terminal actions" }))
    await screen.findByRole("menu")
    await settle()
  }

  // The app menu is a DRILL inside the pane menu now, named for the cog it
  // stands in for, so reaching it is two steps on this surface as it already
  // is on the phone's.
  async function openAppMenu() {
    await openMenu()
    const drill = screen
      .getAllByRole("menuitem")
      .find((e) => e.textContent?.includes("Settings"))
    fireEvent.click(drill!)
    await settle()
  }

  it("carries the trigger even in its collapsed form", () => {
    // A terminal pane has no tab strip, so the pill is grip, macros, `⋯` and
    // the way out. The menu is not one of the parts that folds away.
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    expect(screen.getByRole("button", { name: "Terminal actions" })).toBeTruthy()
  })

  it("opens the pane's own actions, which theater took the sidebar away from", async () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    await openMenu()
    const rendered = screen.getAllByRole("menuitem").map((e) => e.textContent)
    expect(rendered.some((t) => t?.includes("Close…"))).toBe(true)
    expect(rendered.some((t) => t?.includes("Open editor in new tab"))).toBe(
      true,
    )
  })

  it("opens the same menu the header's cog opens", async () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    await openAppMenu()

    // Driven from the model, never a hand-written list: the pill renders the
    // shared body, so a new app-menu entry arrives here with no change of ours.
    const topLevel = appMenuModel({
      ghAvailable: false,
      githubIntegrationEnabled: false,
      canSignOut: false,
      layout: { shown: "computer", choice: null },
    }).filter((e) => e.kind !== "separator")
    const rendered = screen.getAllByRole("menuitem").map((e) => e.textContent)
    for (const entry of topLevel) {
      if (entry.kind === "separator") continue
      expect(rendered.some((t) => t?.includes(entry.title))).toBe(true)
    }
  })

  it("keeps the way out inside the one menu as well", async () => {
    // Whatever else the mode hides, the way back is inside the `⋯` a user can
    // always find.
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    await openMenu()
    const item = screen
      .getAllByRole("menuitem")
      .find((e) => e.textContent?.includes("Leave theater mode"))
    expect(item).toBeTruthy()
    fireEvent.click(item!)
    expect(exitTheaterMock).toHaveBeenCalledTimes(1)
  })
})

describe("the floating theater pill", () => {
  it("always carries the way out, as the cluster's own theater toggle", () => {
    // ONE CONTROL, NOT TWO. The computer's pill has no dedicated exit button
    // beside the toggle; the toggle is at its head, and because the pill only
    // exists while the mode is on, that toggle IS the exit and says so.
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    const exit = screen.getByTestId("pane-theater-toggle")
    expect(exit.getAttribute("aria-label")).toBe("Leave theater mode")
    expect(exit.getAttribute("aria-pressed")).toBe("true")
    fireEvent.click(exit)
    expect(toggleTheaterMock).toHaveBeenCalledTimes(1)
  })

  it("carries a macros trigger beside it", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    expect(screen.getByRole("button", { name: "Run a macro" })).toBeTruthy()
  })

  it("carries no tab status at all, on any shape of agent", () => {
    // The expander came out: the agents list is where tab status lives, and a
    // second, smaller copy of it floating over the terminal was a place for
    // the two to disagree. Attention arrives as a toast, which reaches the
    // user whatever surface they are looking at.
    render(
      <TheaterPill
        target={agentTarget}
        session={session([
          tab({ id: "s1" }),
          tab({ id: "t2", provider: "codex", working: true, needs_attention: true }),
        ])}
      />,
    )
    expect(screen.queryByRole("button", { name: /other tab/i })).toBeNull()
    expect(screen.queryAllByRole("tab").length).toBe(0)
    expect(screen.queryByLabelText("Needs attention")).toBeNull()
  })

  it("takes focus onto the way out when the chrome left nothing focused", () => {
    // Entering from the header button destroys that button, so focus falls to
    // the body; the pill is the nearest thing to what the user was doing.
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    expect(document.activeElement).toBe(
      screen.getByRole("button", { name: "Leave theater mode" }),
    )
  })

  it("leaves focus alone when something else already holds it", () => {
    const field = document.createElement("textarea")
    document.body.appendChild(field)
    field.focus()
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    expect(document.activeElement).toBe(field)
    field.remove()
  })

  it("paints the grip as a grab indicator, not as a button", () => {
    // IT IS A HANDLE, NOT AN ACTION. A tap on it does nothing by design, so a
    // hover fill and a press nudge were promising something it does not have.
    // What survives is the focus ring (the keyboard user's only sight of where
    // the arrow keys are pointed) and the grab/grabbing cursor pair.
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    const cls = grip().className
    expect(cls).toContain("cursor-grab")
    expect(cls).toContain("active:cursor-grabbing")
    expect(cls).toContain("hover:bg-transparent")
    // The tooltip stamps data-popup-open on its trigger, and the button base
    // repaints that state as a pressed fill; the grip must override it or a
    // sustained hover ends up painting through the tooltip's side door.
    expect(cls).toContain("data-[popup-open]:bg-transparent")
    expect(cls).not.toContain("hover:bg-muted")
    expect(cls).not.toContain("hover:text-foreground")
    expect(cls).not.toContain("translate-y-px")
    // Still a real, focusable, keyboard-operable control: the nudge keys have
    // to have somewhere to land, and the label names the gesture out loud
    // because no ARIA role describes a two-axis move handle.
    expect(grip().tagName).toBe("BUTTON")
    expect(grip().getAttribute("aria-label")).toContain("arrow keys")
  })
})

describe("the pill while the select-text mode is on", () => {
  const desktopWidth = window.innerWidth
  afterEach(() => {
    Object.defineProperty(window, "innerWidth", { value: desktopWidth, configurable: true })
  })

  it("carries Copy and Done beside its menu and the part switch, with its signal", () => {
    Object.defineProperty(window, "innerWidth", { value: 500, configurable: true })
    const agent = { ...session([tab({ id: "s1" })]), status: "active", needs_attention: true }
    mockState = {
      bootstrap: null,
      theater: true,
      spine: {
        projects: [],
        sessions: [agent],
        terminals: [
          { id: "t1", owner: { kind: "session", session_id: "s1" }, label: "t1", sort_order: 0 },
        ],
      },
    } as unknown as DuxState
    const onTerminal = {
      kind: "terminal" as const,
      terminalId: "t1",
      owner: { kind: "session" as const, sessionId: "s1" },
    }
    render(<TheaterPill target={onTerminal} session={agent} />)
    const menu = screen.getByLabelText("Session actions")
    act(() => {
      registerPaneSelectMode("t1", { active: true, enter() {}, pressCopy() {}, copy() {}, done() {} })
    })
    expect(screen.getByTestId("pane-select-copy")).toBeTruthy()
    expect(screen.getByTestId("pane-select-done")).toBeTruthy()
    expect(screen.queryByTestId("pane-theater-toggle")).toBeNull()
    const toggle = screen.getByTestId("pane-part-switch")
    expect(toggle.getAttribute("aria-label")).toBe("Show the agent, needs you")
    expect(toggle.querySelector("[data-slot='working-glyph']")!.className).toContain(
      "motion-safe:animate-attention-pulse",
    )
    expect(screen.getByLabelText("Session actions")).toBe(menu)
  })
})

// ONE PILL, ONE LOOK. The computer's pill and the phone's were two different
// arrangements of the same idea for historical reasons: the computer's predates
// the docked flap entirely. There is one component now and no variant prop, so
// what these pin is that the SUBJECT decides the control set and the surface
// decides nothing at all about how any of it is drawn.
describe("one pill on both form factors", () => {
  const surfaces: Array<["resting" | "flying", FlightPhase | null]> = [
    // A computer mounts it resting: there is no docked flap on that surface to
    // leave from or land on, so no stage ever runs.
    ["resting", null],
    // A phone arrives here at the end of a flight.
    ["flying", "floating"],
  ]

  function names(): string[] {
    return screen
      .getAllByRole("button")
      .map((b) => b.getAttribute("aria-label") ?? "")
  }

  it.each(surfaces)(
    "carries the same controls for an agent, %s",
    (_kind, flight) => {
      mockState = {
        bootstrap: null,
        theater: true,
        changes: {
          sessionId: "s1",
          phase: "loaded",
          staged: [],
          unstaged: [{ path: "a" }, { path: "b" }],
        },
      } as unknown as DuxState
      render(
        <TheaterPill
          target={agentTarget}
          session={session([tab({ id: "s1" })])}
          flight={flight}
        />,
      )
      expect(names()).toEqual([
        "Drag handle: drag, or use the arrow keys, to move the pill",
        "Leave theater mode",
        "Run a macro",
        "2 changed files",
        "Session actions",
      ])
    },
  )

  it.each(surfaces)(
    "drops the changed-file count for a terminal, %s",
    (_kind, flight) => {
      // The one thing that legitimately differs is WHAT IS IN IT, and it is the
      // pane's subject that decides: a terminal has no changed-file summary, on
      // a computer exactly as on a phone. Same rule, same code.
      render(
        <TheaterPill
          target={terminalTarget}
          session={undefined}
          flight={flight}
        />,
      )
      expect(names()).toEqual([
        "Drag handle: drag, or use the arrow keys, to move the pill",
        "Leave theater mode",
        "Run a macro",
        "Terminal actions",
      ])
    },
  )

  it.each(surfaces)("wears the same capsule and tokens, %s", (_kind, flight) => {
    render(
      <TheaterPill target={terminalTarget} session={undefined} flight={flight} />,
    )
    const box = pill()
    // The capsule itself: one radius, one gap, one padding, the band's opaque
    // fill rather than a glass panel.
    for (const token of [
      "rounded-full",
      `gap-${THEATER_PILL_ROW_GAP_PX / 4}`,
      "p-1",
      "dux-pill-surface",
      "shadow-lg",
    ]) {
      expect(box.className).toContain(token)
    }
    expect(box.className).not.toContain("backdrop-blur")
    expect(box.className).not.toContain("bg-card")
    // And the grip, which is the one control whose width is arithmetic the
    // flight depends on.
    expect(grip().className).toContain(`w-[${THEATER_PILL_GRIP_W_PX}px]`)
    // Every other control is the shared 40px circle; the count is the one that
    // is wider than it is tall, because a number is data.
    expect(
      screen.getByTestId("pane-theater-toggle").className,
    ).toContain("size-10")
  })
})

// WHERE THE PILL SITS, AND MOVING IT.
//
// The pill is the one thing left floating over a full-height terminal, so it is
// also the one thing that can cover the line the user is waiting for. The answer
// is a drag, and these pin the two halves that make a drag safe here: the grip's
// travel slop is what separates it from the taps of the buttons beside it (a
// hold is deliberately not part of it, on either pointer kind), and nothing
// under the pill may see the pointer while it moves, or the terminal starts a
// long-press selection under the user's finger.
const CORNER = { left: "586px", top: "538px" }

function pill() {
  return screen.getByTestId("theater-pill")
}

function grip() {
  return screen.getByTestId("theater-pill-grip")
}

function down(el: Element, opts: Record<string, unknown>) {
  fireEvent.pointerDown(el, { pointerId: 1, isPrimary: true, ...opts })
}

function move(x: number, y: number, pointerType = "mouse") {
  fireEvent.pointerMove(grip(), { pointerId: 1, pointerType, clientX: x, clientY: y })
}

function up(x: number, y: number, pointerType = "mouse") {
  fireEvent.pointerUp(grip(), { pointerId: 1, pointerType, clientX: x, clientY: y })
}

function stored() {
  const raw = localStorage.getItem(THEATER_PILL_POSITION_KEY)
  return raw === null ? null : JSON.parse(raw)
}

describe("moving the theater pill", () => {
  it("starts in the corner it has always sat in", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    expect(pill().style.left).toBe(CORNER.left)
    expect(pill().style.top).toBe(CORNER.top)
  })

  it("comes back where this device left it", () => {
    localStorage.setItem(THEATER_PILL_POSITION_KEY, '{"x":40,"y":60}')
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    expect(pill().style.left).toBe("40px")
    expect(pill().style.top).toBe("60px")
  })

  it("clamps a remembered position into a surface that has since shrunk", () => {
    localStorage.setItem(THEATER_PILL_POSITION_KEY, '{"x":700,"y":500}')
    surfaceBox = { left: 0, top: 0, width: 390, height: 400 }
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    expect(pill().style.left).toBe("190px")
    expect(pill().style.top).toBe("352px")
  })

  it("ignores a stored position that is not one", () => {
    localStorage.setItem(THEATER_PILL_POSITION_KEY, "{oh no}")
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    expect(pill().style.left).toBe(CORNER.left)
  })

  it("carries a grip that says what it is for", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    // It names BOTH gestures, because no ARIA role describes a two-axis move
    // handle and the arrow keys are a keyboard user's only way to clear an
    // occluded corner.
    expect(grip().getAttribute("aria-label")).toMatch(/drag/i)
    expect(grip().getAttribute("aria-label")).toMatch(/arrow keys/i)
    expect(grip().getAttribute("aria-label")).toMatch(/move the pill/i)
  })

  it("moves with a mouse drag and remembers where it landed", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    down(grip(), { pointerType: "mouse", clientX: 600, clientY: 550 })
    // Past the travel gate: from here the press is a drag.
    move(590, 540)
    move(500, 400)
    up(500, 400)
    expect(pill().style.left).toBe("486px")
    expect(pill().style.top).toBe("388px")
    expect(stored()).toEqual({ x: 486, y: 388 })
  })

  it("keeps the pill inside the surface however far the pointer goes", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    down(grip(), { pointerType: "mouse", clientX: 600, clientY: 550 })
    move(-900, -900)
    up(-900, -900)
    expect(pill().style.left).toBe("0px")
    expect(pill().style.top).toBe("0px")
  })

  it("does nothing on a plain tap of the grip", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    down(grip(), { pointerType: "mouse", clientX: 600, clientY: 550 })
    move(602, 551)
    up(602, 551)
    expect(pill().style.left).toBe(CORNER.left)
    expect(stored()).toBeNull()
  })

  it("forgets a gesture the browser cancels out from under it", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    down(grip(), { pointerType: "mouse", clientX: 600, clientY: 550 })
    fireEvent.pointerCancel(grip(), { pointerId: 1, pointerType: "mouse" })
    // The whole gesture is gone, not merely paused: the moves that follow are
    // somebody else's, and the release at the end of them commits nothing.
    move(400, 300)
    up(400, 300)
    expect(pill().style.left).toBe(CORNER.left)
    expect(pill().style.top).toBe(CORNER.top)
    expect(stored()).toBeNull()
  })

  it("commits nothing when the pill is unmounted under the finger", () => {
    const view = render(<TheaterPill target={terminalTarget} session={undefined} />)
    down(grip(), { pointerType: "touch", clientX: 600, clientY: 550 })
    move(560, 500, "touch")
    view.unmount()
    // An unmount is not a drop, so the place the finger had reached is not the
    // place the device remembers.
    expect(stored()).toBeNull()
  })

  // A SURFACE THAT CHANGES SHAPE MID-DRAG ENDS THE DRAG.
  //
  // The transform the pill is moved by is measured from the base it was pressed
  // at, and a re-clamp moves the coordinates that base is written in: applied
  // together they move the pill twice. Rebasing the live gesture would mean
  // re-projecting the pointer into a surface it never pressed in, for a gesture
  // whose two causes (a rotation, a keyboard coming up) have already interrupted
  // the user. Ending it is the simpler correct answer, and it commits, like
  // every other interruption here.
  it("ends a live drag when the surface changes shape under it", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    down(grip(), { pointerType: "mouse", clientX: 600, clientY: 550 })
    move(500, 400)
    surfaceBox = { left: 0, top: 0, width: 390, height: 400 }
    act(() => playResize())
    expect(pill().style.transform).toBe("")
    expect(stored()).toEqual({ x: 486, y: 388 })
    // Clamped into the surface it now has, and deaf to the rest of the gesture.
    expect(pill().style.left).toBe("190px")
    move(200, 100)
    up(200, 100)
    expect(pill().style.left).toBe("190px")
  })

  it("keeps a live drag through the pill's own box changing size", () => {
    // The pill's own box really does change width while it is on screen (the
    // grip slot opens and closes across the phone's detach and return), so
    // treating that as an interruption would end a drag for a reason that has
    // nothing to do with the pointer.
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    down(grip(), { pointerType: "mouse", clientX: 600, clientY: 550 })
    move(500, 400)
    pillBox = { left: 0, top: 0, width: 180, height: 48 }
    act(() => playPillResize())
    move(400, 300)
    up(400, 300)
    expect(pill().style.left).toBe("386px")
    expect(pill().style.top).toBe("288px")
  })

  // THE TWO WAYS A GESTURE ENDS WITHOUT A RELEASE, both of which the divider
  // drags already handle. A capture the browser hands to something else and a
  // window that loses focus leave the pill mid-drag: the transform is on the
  // element, `dragging` is true, and no pointerup is ever coming.
  //
  // Both COMMIT rather than revert. The pill is already under the pointer, the
  // user watched it get there, and snapping it back to a corner they deliberately
  // moved it off would undo the gesture after the fact. A press that never
  // lifted still commits nothing: that is a tap, and taps do nothing here.
  it("commits and settles when the browser takes the capture away", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    down(grip(), { pointerType: "mouse", clientX: 600, clientY: 550 })
    move(500, 400)
    fireEvent.lostPointerCapture(grip(), { pointerId: 1, pointerType: "mouse" })
    expect(pill().style.left).toBe("486px")
    expect(pill().style.transform).toBe("")
    expect(stored()).toEqual({ x: 486, y: 388 })
    // And the gesture is forgotten: a late release moves nothing.
    up(300, 200)
    expect(pill().style.left).toBe("486px")
  })

  it("keeps a tap a tap when the capture goes away before the lift", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    down(grip(), { pointerType: "mouse", clientX: 600, clientY: 550 })
    fireEvent.lostPointerCapture(grip(), { pointerId: 1, pointerType: "mouse" })
    expect(pill().style.left).toBe(CORNER.left)
    expect(stored()).toBeNull()
  })

  it("commits and settles when the window loses focus mid-drag", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    down(grip(), { pointerType: "mouse", clientX: 600, clientY: 550 })
    move(500, 400)
    fireEvent.blur(window)
    expect(pill().style.left).toBe("486px")
    expect(pill().style.transform).toBe("")
    expect(stored()).toEqual({ x: 486, y: 388 })
  })

  it("lifts under a finger on its first move past the slop, with no hold at all", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    down(grip(), { pointerType: "touch", clientX: 600, clientY: 550 })
    // No clock is advanced anywhere in this test: the grip is a dedicated drag
    // handle, so the move itself is the whole gate.
    move(560, 500, "touch")
    up(560, 500, "touch")
    expect(pill().style.left).toBe("546px")
    expect(pill().style.top).toBe("488px")
    expect(stored()).toEqual({ x: 546, y: 488 })
  })

  it("keeps a finger inside the slop a tap, so the pill does not twitch", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    down(grip(), { pointerType: "touch", clientX: 600, clientY: 550 })
    move(596, 547, "touch")
    up(596, 547, "touch")
    expect(pill().style.left).toBe(CORNER.left)
    expect(pill().style.top).toBe(CORNER.top)
    expect(stored()).toBeNull()
  })

  it("leaves a finger press that never moved alone, so a tap stays a tap", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    down(grip(), { pointerType: "touch", clientX: 600, clientY: 550 })
    up(600, 550, "touch")
    expect(pill().style.left).toBe(CORNER.left)
    expect(stored()).toBeNull()
  })

  // NOTHING ABOVE THE PILL SEES THE GESTURE, for either pointer kind.
  //
  // What this protects is the ANCESTORS: the pane box the pill is rendered in
  // and everything above it, which own drag, focus and dismissal handlers of
  // their own. The terminal's long-press selection is NOT among them (xterm's
  // listeners live in a sibling subtree, not an ancestor of the pill); that one
  // is the grip's `touch-none`, which stops the browser scrolling, zooming or
  // raising its own long-press out from under the drag.
  it.each(["mouse", "touch"])(
    "keeps every %s event of the gesture away from the tree above it",
    (pointerType) => {
      const seen: string[] = []
      render(
        <div
          onPointerDown={() => seen.push("down")}
          onPointerMove={() => seen.push("move")}
          onPointerUp={() => seen.push("up")}
        >
          <TheaterPill target={terminalTarget} session={undefined} />
        </div>,
      )
      down(grip(), { pointerType, clientX: 600, clientY: 550 })
      move(500, 450, pointerType)
      up(500, 450, pointerType)
      expect(seen).toEqual([])
    },
  )

  it("still leaves theater on a tap of the way out", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    fireEvent.click(screen.getByRole("button", { name: "Leave theater mode" }))
    expect(toggleTheaterMock).toHaveBeenCalledTimes(1)
    expect(pill().style.left).toBe(CORNER.left)
  })

  it("moves a step per arrow key while the grip has focus, and remembers it", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    fireEvent.keyDown(grip(), { key: "ArrowLeft" })
    expect(pill().style.left).toBe("570px")
    fireEvent.keyDown(grip(), { key: "ArrowUp" })
    expect(pill().style.top).toBe("522px")
    expect(stored()).toEqual({ x: 570, y: 522 })
  })

  it("leaves every other key on the grip to the page", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    expect(fireEvent.keyDown(grip(), { key: "Enter" })).toBe(true)
    expect(pill().style.left).toBe(CORNER.left)
  })

  it("re-derives its corner when the surface rotates under it", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    surfaceBox = { left: 0, top: 0, width: 390, height: 400 }
    act(() => playResize())
    // Nobody has placed this pill, so the rotation gets the corner it would
    // have started in on a surface this size, margin and all, rather than the
    // old corner clamped flush against the new edge.
    expect(pill().style.left).toBe("176px")
    expect(pill().style.top).toBe("338px")
  })

  // WHAT THE USER ASKED FOR IS KEPT SEPARATELY FROM WHERE THE PILL FITS TODAY.
  //
  // Every clamp is against a surface and a pill of the moment, and both change:
  // a wider pill (e.g. a changed-file count or open grip slot) shoves it left. Clamping the
  // already-clamped value makes that shove permanent, because the position it
  // would return to has been overwritten by the position it was pushed to. So
  // the intent is what is stored and re-clamped, and the clamp is re-derived.
  const expandedPill = { width: 420, height: 48 }

  it("gives the corner back when a wider pill that shoved it narrows again", () => {
    // The pill's own box really does change width while it is on screen: the
    // grip slot opens across the detach flight and closes across the return.
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    expect(pill().style.left).toBe(CORNER.left)

    pillBox = expandedPill
    act(() => playPillResize())
    // Still the corner, for a wider pill: an unplaced pill keeps its margin.
    expect(pill().style.left).toBe("366px")

    pillBox = PILL_BOX
    act(() => playPillResize())
    expect(pill().style.left).toBe(CORNER.left)
  })

  it("gives a dragged position back after the same shove", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    down(grip(), { pointerType: "mouse", clientX: 600, clientY: 550 })
    move(900, 550)
    up(900, 550)
    expect(pill().style.left).toBe("600px")

    pillBox = expandedPill
    act(() => playPillResize())
    expect(pill().style.left).toBe("380px")

    pillBox = PILL_BOX
    act(() => playPillResize())
    expect(pill().style.left).toBe("600px")
    // And the shove was never mistaken for a choice.
    expect(stored()).toEqual({ x: 600, y: 538 })
  })

  it("never writes a re-clamp to storage, because a window moved the pill", () => {
    localStorage.setItem(THEATER_PILL_POSITION_KEY, '{"x":500,"y":400}')
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    expect(pill().style.left).toBe("500px")

    surfaceBox = { left: 0, top: 0, width: 390, height: 400 }
    act(() => playResize())
    expect(pill().style.left).toBe("190px")
    expect(stored()).toEqual({ x: 500, y: 400 })

    surfaceBox = { left: 0, top: 0, width: 800, height: 600 }
    act(() => playResize())
    expect(pill().style.left).toBe("500px")
  })

  it("writes nothing at all when nobody has ever moved it", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    surfaceBox = { left: 0, top: 0, width: 390, height: 400 }
    act(() => playResize())
    expect(stored()).toBeNull()
  })

  it("teaches the grip once per page load while dux says it may", async () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    await waitFor(() => expect(notifyInfoMock).toHaveBeenCalledTimes(1))
    expect(claimHintMock).toHaveBeenCalledWith("theater_pill_grip")
    expect(String(notifyInfoMock.mock.calls[0][0])).toMatch(/grip/i)
    // Not sticky: nothing is lost if it goes unread, and a pinned toast over a
    // mode whose whole purpose is screen space would be its own joke. Asserted
    // as the CALL SHAPE, because reading `.sticky` off an options argument that
    // is not passed at all is undefined either way and can never fail.
    expect(notifyInfoMock.mock.calls[0]).toHaveLength(1)
    cleanup()
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    await act(async () => {})
    expect(claimHintMock).toHaveBeenCalledTimes(1)
    expect(notifyInfoMock).toHaveBeenCalledTimes(1)
  })

  it("says nothing once dux says the grip was taught", async () => {
    claimHintMock.mockResolvedValue(false)
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    await act(async () => {})
    expect(claimHintMock).toHaveBeenCalledTimes(1)
    expect(notifyInfoMock).not.toHaveBeenCalled()
  })

  it("drops the settle animation for a viewer who asked for less motion", () => {
    vi.stubGlobal(
      "matchMedia",
      vi.fn((query: string) => ({
        matches: true,
        media: query,
        onchange: null,
        addEventListener: () => {},
        removeEventListener: () => {},
        addListener: () => {},
        removeListener: () => {},
        dispatchEvent: () => false,
      })),
    )
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    expect(pill().className).not.toContain("transition-[left,top]")
    // The clamp still happens; only the animation is gone.
    expect(pill().style.left).toBe(CORNER.left)
  })

  // THE DROP IS NOT A SETTLE. While the drag is live the pill is moved by a
  // transform, and the drop replaces that transform with real coordinates. Both
  // halves land in one commit, and that commit is also the one that re-enables
  // the settle animation, so an animated drop eases from the corner the pill was
  // dragged OUT of, all the way back to the finger. In a real browser without
  // the suppression, 50ms after release the pill was still 185px from where it
  // was dropped.
  it("lands where it was dropped instead of sliding in from the old corner", async () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    down(grip(), { pointerType: "mouse", clientX: 600, clientY: 550 })
    move(500, 400)
    up(500, 400)
    expect(pill().style.left).toBe("486px")
    expect(pill().className).not.toContain("transition-[left,top]")
    // And only for that one commit: every later clamp still eases.
    await act(
      () => new Promise<void>((done) => requestAnimationFrame(() => done())),
    )
    expect(pill().className).toContain("transition-[left,top]")
  })

  // The top chrome collapsing over a pill already at rest (theater entered
  // with no flight) grows the surface upward under its bottom corner: the pill
  // stays where it is on screen, so its new coordinates must not ease, or it
  // slides up with the surface and back down.
  it("holds still while the surface grows under the corner it rests in", async () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    surfaceBox = { ...surfaceBox, top: -44, height: 644 }
    act(() => playResize())
    expect(pill().style.top).toBe("582px")
    expect(pill().className).not.toContain("transition-[left,top]")
    await act(
      () => new Promise<void>((done) => requestAnimationFrame(() => done())),
    )
    expect(pill().className).toContain("transition-[left,top]")
  })

  it("settles with an animation for everybody else", () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    expect(pill().className).toContain("transition-[left,top]")
  })
})

// ONE `⋯` IN THEATER, and it is this one. On a computer the mode takes the
// whole window, so the pane renders no input row to anchor its own ellipsis and
// publishes the items for the pill instead. Without this the typing-surface
// switch and "Attach a file…" would be unreachable for the duration of a mode
// whose entire point is staying in it.
describe("the input items the pill folds in", () => {
  const settle = () => new Promise((r) => setTimeout(r, 40))

  async function openMenu() {
    fireEvent.click(screen.getByRole("button", { name: "Terminal actions" }))
    await screen.findByRole("menu")
    await settle()
  }

  function items(): (string | null)[] {
    return screen.getAllByRole("menuitem").map((e) => e.textContent)
  }

  it("shows the switch and the attach the pane published", async () => {
    const attach = vi.fn()
    registerAttachCapability("tm1", attach)
    registerPaneInputGroup("tm1", { surfaceSwitch: true, keysToggle: false })
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    await openMenu()

    expect(items().some((t) => t?.includes("Use virtual input"))).toBe(true)
    const attachItem = screen
      .getAllByRole("menuitem")
      .find((e) => e.textContent?.includes("Attach a file"))
    expect(attachItem).toBeTruthy()
    fireEvent.click(attachItem!)
    expect(attach).toHaveBeenCalledTimes(1)
  })

  // BOTH DIRECTIONS, by what the pane says is live: the way to the box while
  // it is not up, the way out of it while it is.
  it("offers the switch in the direction the pane's live surface implies", async () => {
    registerPaneInputGroup("tm1", {
      surfaceSwitch: true,
      composeSurface: false,
      keysToggle: false,
    })
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    await openMenu()

    expect(items().some((t) => t?.includes("Use virtual input"))).toBe(true)
    expect(
      items().some((t) => t?.includes("Type directly in the terminal")),
    ).toBe(false)
    cleanup()
    registerPaneInputGroup("tm1", {
      surfaceSwitch: true,
      composeSurface: true,
      keysToggle: false,
    })
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    await openMenu()
    expect(
      items().some((t) => t?.includes("Type directly in the terminal")),
    ).toBe(true)
    expect(items().some((t) => t?.includes("Use virtual input"))).toBe(false)
  })

  // An attach no mounted owner pane can perform is not an item: it would open
  // nothing. The act and the item are the same registration, so this is the
  // whole gate.
  it("drops the attach when no mounted pane can perform it", async () => {
    registerPaneInputGroup("tm1", { surfaceSwitch: false, keysToggle: false })
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    await openMenu()

    expect(items().some((t) => t?.includes("Attach a file"))).toBe(false)
  })

  // Nothing published and no attach capability: no group at all, label
  // included, rather than an empty heading over the app menu.
  it("carries no input group while the pane publishes nothing", async () => {
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    await openMenu()

    expect(items().some((t) => t?.includes("Use virtual input"))).toBe(false)
    expect(items().some((t) => t?.includes("Attach a file"))).toBe(false)
    expect(screen.queryByText("Input")).toBeNull()
    expect(items().some((t) => t?.includes("Leave theater mode"))).toBe(true)
  })

  // It reads the pane it is painted over, never whichever registered last.
  it("ignores a group published by another pane", async () => {
    registerPaneInputGroup("someone-else", {
      surfaceSwitch: true,
      keysToggle: false,
    })
    render(<TheaterPill target={terminalTarget} session={undefined} />)
    await openMenu()

    expect(items().some((t) => t?.includes("Use virtual input"))).toBe(false)
  })
})

// THE FLIGHT'S ARITHMETIC, ACTUALLY RUN.
//
// Everything above pins what the pill IS at each stage. This block runs the
// imperative half: with a measured dock and a measured pill, the choreography
// really writes the transform, the radius, the pinned coordinates and the
// parking, so the numbers are checked rather than assumed. jsdom lays nothing
// out, which is exactly why every box here is stubbed: what is under test is
// the arithmetic, not the browser.
describe("the phone flight, with real boxes to measure", () => {
  const mobileTarget = { kind: "agent" as const, sessionId: "s1", tabId: "s1" }

  /// The docked flap, as the flight sees it: an element that answers with a
  /// rect. It is registered rather than rendered, because the real one is a
  /// sibling of the pane and reaches the pill the same way.
  function mountDock(fill = "var(--dux-flap-bg)") {
    const el = document.createElement("div")
    el.dataset.testid = "flap-dock"
    // The flap publishes its own body colour, which is the band's: the strip's
    // composited tone, or the plain background with no strip on screen.
    el.style.setProperty(FLAP_FILL_VAR, fill)
    document.body.appendChild(el)
    const retire = registerFlapElement(el)
    return () => {
      retire()
      el.remove()
    }
  }

  function flying(flight: FlightPhase) {
    return (
      <TheaterPill
        target={mobileTarget}
        session={session([tab({ id: "s1" })])}
        flight={flight}
      />
    )
  }

  let retireDock = () => {}
  beforeEach(() => {
    mockState = {
      bootstrap: null,
      theater: true,
      changes: { sessionId: "s1", phase: "loaded", staged: [], unstaged: [] },
    } as unknown as DuxState
    // The capsule's radius is HALF THE PAINTED HEIGHT, so the morph needs a
    // height to halve; jsdom reports zero for every box it never laid out.
    Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
      configurable: true,
      get: () => 48,
    })
    retireDock = mountDock()
  })

  afterEach(() => {
    vi.restoreAllMocks()
    retireDock()
    // @ts-expect-error restoring jsdom's own zero-size getter
    delete HTMLElement.prototype.offsetHeight
  })

  it("measures the slot at the width the class actually draws", () => {
    // The slot is arithmetic in one place and a utility class in another, and
    // nothing else makes the two agree: a grip drawn wider than the resting
    // corner allows for hangs the pill's edge outside the surface again.
    render(flying("floating"))
    const cls = screen.getByTestId("theater-pill-grip").className
    expect(cls).toContain(`w-[${THEATER_PILL_GRIP_W_PX}px]`)
    expect(pill().className).toContain(`gap-${THEATER_PILL_ROW_GAP_PX / 4}`)
    expect(THEATER_PILL_GRIP_SLOT_PX).toBe(
      THEATER_PILL_GRIP_W_PX + THEATER_PILL_ROW_GAP_PX,
    )
  })

  it("leaves room for the grip slot the detach is about to open", () => {
    // The pill starts every detach gripless, and a resting corner derived from
    // that narrower box hangs its right edge outside the surface the moment the
    // slot opens. 800 - (200 + 20) - 14.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    render(flying("detaching"))
    expect(pill().style.left).toBe("566px")
  })

  it("keeps its resting corner while the grip slot opens on the travel's clock", () => {
    // The gripless class comes off at the START of the slot's widening, so the
    // box the next resize measures is still the collapsed one. Settling on it
    // moved the pill a whole slot to the right under a transform computed for
    // where it was, and the cluster lurched sideways one frame into the flight.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    render(flying("detaching"))
    expect(pill().className).not.toContain(PILL_GRIPLESS_CLASS)
    for (const occupied of [0, 9, THEATER_PILL_GRIP_SLOT_PX]) {
      gripOccupied = occupied
      pillBox = { ...pillBox, width: 200 + occupied }
      act(() => playPillResize())
      expect(pill().style.left).toBe("566px")
    }
  })

  it("does not drift its corner on a surface change while the grip slot is in transit", () => {
    // A flight turned around in mid-air flies while the chrome is still moving,
    // so the surface resizes under a pill whose grip slot is half open. The box
    // and the grip's offset are snapped to the layout grid independently, so
    // reading the settled width off that frame lands a fraction of a pixel off,
    // and the pill comes to rest beside the corner every other flight uses.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    render(flying("detaching"))
    expect(pill().style.left).toBe("566px")
    gripOccupied = 9.016
    pillBox = { ...pillBox, width: 209 }
    surfaceBox = { ...surfaceBox, height: 640 }
    act(() => playResize())
    expect(pill().style.left).toBe("566px")
  })

  it("follows the controls changing width while the grip slot is in transit", () => {
    // The width an earlier frame gave is only a stand-in for noise. A cluster
    // that really grew mid-flight (a count appearing) must move its corner.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    render(flying("floating"))
    // The open slot is inside this box: 800 - 200 - 14.
    expect(pill().style.left).toBe("586px")
    // The controls grow by 20 while the slot is 9 of its 20 open.
    gripOccupied = 9
    pillBox = { ...pillBox, width: 209 }
    act(() => playPillResize())
    // 800 - (209 + 11) - 14.
    expect(pill().style.left).toBe("566px")
  })

  it("treats a collapsed slot as settled at a fractional device pixel ratio", () => {
    // At 1.5x the collapsed grip's border and margin round differently, so the
    // slot is a fraction of a pixel off zero. That is still a settled frame,
    // and its width is the one to keep, not a guess carried from before.
    vi.stubGlobal("devicePixelRatio", 1.5)
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    gripOccupied = 0.333
    pillBox = { ...pillBox, width: 200.333 }
    render(flying("detaching"))
    expect(pill().style.left).toBe("566px")
    pillBox = { ...pillBox, width: 230.333 }
    act(() => playPillResize())
    // 800 - (230 + 20) - 14.
    expect(pill().style.left).toBe("536px")
  })

  it("lands a re-clamp in the same frame as the surface change that caused it", () => {
    // A flight turned around mid-air travels while the chrome is still moving
    // the surface, and the pill's resting point is re-derived from every one
    // of those frames. A position that lands a frame late paints the pill a
    // frame of chrome motion off its path and then catches up: a wobble. The
    // browser paints straight after the resize notification, so the new
    // coordinates have to be on the element when the callback returns.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    render(flying("detaching"))
    expect(pill().style.top).toBe(CORNER.top)
    surfaceBox = { ...surfaceBox, height: 640 }
    // Deliberately not wrapped in act(): nothing flushes React after it.
    playResize()
    expect(pill().style.top).toBe("578px")
  })

  it("pulls off wearing the flap's shape and lands as a capsule", () => {
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    render(flying("detaching"))
    const box = pill()
    // The end values of the morph: a capsule at half the painted height, on the
    // travel's own clock, with its own layer while it moves.
    expect(box.style.borderRadius).toBe("24px")
    expect(box.style.transform).toBe("")
    expect(box.style.transition).toContain("transform 320ms")
    expect(box.style.transition).toContain("border-radius 200ms")
    expect(box.style.willChange).toBe("transform")
  })

  it("flies home from where it sits to where the dock is", () => {
    pillBox = { left: 566, top: 538, width: 220, height: 48 }
    flapBox = { left: 200, top: 4, width: 220, height: 48 }
    render(flying("returning"))
    const box = pill()
    // Pinned on the coordinates it is LEAVING, then translated onto the dock's.
    expect(box.style.left).toBe("566px")
    expect(box.style.top).toBe("538px")
    expect(box.style.transform).toBe("translate(-366px, -534px)")
    // Both axes are said, so the fallback corner class cannot fight it.
    expect(box.style.right).toBe("auto")
    expect(box.style.bottom).toBe("auto")
  })

  it("leaves from where the user last saw it, through the real sequence", () => {
    // THE WHOLE EXIT, in order, for a pill that is not in its default corner.
    // The commit that starts the flight is also the commit React stops writing
    // the pill's inline coordinates in, so anything the flight measures off the
    // element by then is the static-layout corner rather than the pill: it flew
    // home from a place the user never saw it in. The state is the truth.
    localStorage.setItem(THEATER_PILL_POSITION_KEY, '{"x":120,"y":300}')
    flapBox = { left: 200, top: 4, width: 200, height: 48 }
    const view = render(flying("floating"))
    expect(pill().style.left).toBe("120px")
    expect(pill().style.top).toBe("300px")

    // The top chrome coming back shrinks the surface under the resting pill.
    // This pill still fits, so it does not move, and the flight leaves from the
    // coordinates it has been sitting on all along.
    act(() => view.rerender(flying("expanding")))
    surfaceBox = { left: 0, top: 0, width: 800, height: 380 }
    act(() => playResize())
    expect(pill().style.top).toBe("300px")

    act(() => view.rerender(flying("returning")))
    const box = pill()
    expect(box.style.left).toBe("120px")
    expect(box.style.top).toBe("300px")
    // From THERE to the flap: (200 - 120, 4 - 300).
    expect(box.style.transform).toBe("translate(80px, -296px)")
  })

  it("snaps a pill the returning chrome would push off screen back inside", () => {
    // THE CHROME COMES BACK BEFORE THE FLIGHT DOES, and it takes the surface's
    // height with it. A bottom-hugging pill that is not re-clamped for the
    // shorter surface spends the whole chrome stage hanging below it, out of
    // sight, and the flight then enters from a place the user never saw it in.
    // So it moves, and it moves instantly: the settle is what made re-clamping
    // here look wrong, not the clamp.
    localStorage.setItem(THEATER_PILL_POSITION_KEY, '{"x":120,"y":520}')
    flapBox = { left: 200, top: 4, width: 200, height: 48 }
    const view = render(flying("floating"))
    expect(pill().style.top).toBe("520px")

    act(() => view.rerender(flying("expanding")))
    surfaceBox = { left: 0, top: 0, width: 800, height: 380 }
    act(() => playResize())
    // Inside the shrunken surface: 380 - 48.
    expect(pill().style.top).toBe("332px")
    expect(pill().className).not.toContain("transition-[left,top]")

    // And the flight leaves from the clamped spot, which is where it is painted.
    act(() => view.rerender(flying("returning")))
    const box = pill()
    expect(box.style.top).toBe("332px")
    expect(box.style.transform).toBe("translate(80px, -328px)")
  })

  it("flies home in the surface's own coordinate space, not the viewport's", () => {
    // The pill's coordinates are written in its offset parent's space and the
    // dock is measured in the viewport's, so the translation is only right if
    // the parent's own origin is added back. A surface at the origin cannot tell
    // that apart from subtracting it, or from ignoring it altogether.
    localStorage.setItem(THEATER_PILL_POSITION_KEY, '{"x":120,"y":300}')
    surfaceBox = { left: 50, top: 30, width: 800, height: 600 }
    flapBox = { left: 200, top: 4, width: 200, height: 48 }
    render(flying("returning"))
    const box = pill()
    expect(box.style.left).toBe("120px")
    expect(box.style.top).toBe("300px")
    // Viewport-wise the pill is at (50 + 120, 30 + 300), and the dock is at
    // (200, 4): translate(200 - 170, 4 - 330).
    expect(box.style.transform).toBe("translate(30px, -326px)")
  })

  it("keeps clamping a pill whose exit was abandoned mid-chrome", () => {
    // A mode flipped back during the chrome stage rests at `floating` with no
    // flight at all. Nothing special is owed to that pill: it was clamped on the
    // way through and it goes on being clamped, with the settle back.
    localStorage.setItem(THEATER_PILL_POSITION_KEY, '{"x":120,"y":520}')
    const view = render(flying("floating"))
    act(() => view.rerender(flying("expanding")))
    surfaceBox = { left: 0, top: 0, width: 800, height: 380 }
    act(() => playResize())
    expect(pill().style.top).toBe("332px")

    act(() => view.rerender(flying("floating")))
    expect(pill().style.top).toBe("332px")
    expect(pill().className).toContain("transition-[left,top]")

    // Still live, and still re-derived from the position the user asked for
    // rather than from the place the last clamp pushed it to: 200 - 48.
    surfaceBox = { left: 0, top: 0, width: 800, height: 200 }
    act(() => playResize())
    expect(pill().style.top).toBe("152px")
  })

  it("parks on the dock's real coordinates before it squares up", () => {
    pillBox = { left: 566, top: 538, width: 220, height: 48 }
    flapBox = { left: 200, top: 4, width: 220, height: 48 }
    render(flying("attaching"))
    const box = pill()
    expect(box.style.left).toBe("200px")
    expect(box.style.top).toBe("4px")
    // The transform is cleared and the compositor layer dropped, so the raster
    // re-snaps to the device pixel grid the in-flow flap will paint on.
    expect(box.style.transform).toBe("")
    expect(box.style.willChange).toBe("auto")
    expect(box.style.borderRadius).toBe("0 0 10px 10px")
    expect(box.style.borderTopColor).toBe("transparent")
  })

  it("keeps its own coordinates once the flight lets go of the box", () => {
    // The settled pill is placed by React, from its own position state, and the
    // stage that ends clears what the FLIGHT wrote. It must not take those with
    // it: React's next diff sees values that never changed and rewrites
    // nothing, so a blanket clear strands the pill at the overlay's corner with
    // no inset at all.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const view = render(flying("detaching"))
    act(() => view.rerender(flying("floating")))
    const box = pill()
    expect(box.style.left).toBe("566px")
    expect(box.style.top).toBe(CORNER.top)
    expect(box.style.transform).toBe("")
    expect(box.style.borderRadius).toBe("")
  })

  it("hands the box back mid-air when the mode flips under the flight", () => {
    pillBox = { left: 566, top: 538, width: 220, height: 48 }
    flapBox = { left: 200, top: 4, width: 220, height: 48 }
    const view = render(flying("returning"))
    expect(pill().style.transform).not.toBe("")
    act(() => view.rerender(flying("floating")))
    const box = pill()
    expect(box.style.transform).toBe("")
    expect(box.style.right).toBe("")
    expect(box.style.bottom).toBe("")
    // Its own resting corner for THIS box: 800 - 220 - 14.
    expect(box.style.left).toBe("566px")
  })

  /// Every value the flight writes to one inline property, in order, so a test
  /// can see where a flight STARTS and not only where it ends.
  function recordWrites(
    el: HTMLElement,
    prop: "transform" | "borderRadius" | "translate" | "top" | "left",
  ) {
    const writes: string[] = []
    let proto: object | null = Object.getPrototypeOf(el.style)
    let desc: PropertyDescriptor | undefined
    while (proto && !desc) {
      desc = Object.getOwnPropertyDescriptor(proto, prop)
      proto = Object.getPrototypeOf(proto)
    }
    if (!desc?.set || !desc.get) throw new Error(`no accessor for ${prop}`)
    const { get, set } = desc
    Object.defineProperty(el.style, prop, {
      configurable: true,
      get() {
        return get.call(this)
      },
      set(value: string) {
        writes.push(value)
        set.call(this, value)
      },
    })
    return writes
  }

  /// What the browser reports for the pill while a transition is running:
  /// jsdom has no animation clock, so its computed style is the inline END
  /// value, never the frame on screen.
  function paintMidAir(
    over: Partial<Record<"transform" | "borderRadius" | "translate", string>>,
  ) {
    const real = window.getComputedStyle.bind(window)
    vi.spyOn(window, "getComputedStyle").mockImplementation((el, pseudo) => {
      const style = real(el, pseudo)
      if (!(el instanceof HTMLElement) || el.dataset.testid !== "theater-pill") {
        return style
      }
      return new Proxy(style, {
        get(target, key) {
          if (typeof key === "string" && key in over) {
            return over[key as keyof typeof over]
          }
          const value = Reflect.get(target, key, target)
          return typeof value === "function" ? value.bind(target) : value
        },
      })
    })
  }

  it("turns around where it is painted when theater comes back mid-return", () => {
    // Halfway home, the capsule is wherever its transform has got to. The new
    // departure has to begin THERE: a flight that restarts from the dock, or
    // from the rest it is heading back to, is a jump.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const view = render(flying("returning"))
    const midAir = "matrix(1, 0, 0, 1, -133, -269)"
    paintMidAir({ transform: midAir, borderRadius: "24px" })
    const transforms = recordWrites(pill(), "transform")
    const radii = recordWrites(pill(), "borderRadius")

    act(() => view.rerender(flying("detaching")))
    expect(transforms[0]).toBe(midAir)
    expect(transforms.at(-1)).toBe("")
    // Already a capsule in the air: it never puts the flap's tab shape back on.
    expect(radii).not.toContain(`0 0 ${10}px ${10}px`)
  })

  /// Where a transform list puts the box's corner, for the translations and
  /// translation matrices the flight writes.
  function translationOf(transform: string): { x: number; y: number } {
    let x = 0
    let y = 0
    for (const m of transform.matchAll(/(translate|matrix)\(([^)]*)\)/g)) {
      const n = m[2].split(",").map((v) => Number.parseFloat(v))
      if (m[1] === "translate") {
        x += n[0]
        y += n[1] ?? 0
      } else {
        x += n[4]
        y += n[5]
      }
    }
    return { x, y }
  }

  function paintedCorner(transform: string) {
    const t = translationOf(transform)
    return {
      x: Number.parseFloat(pill().style.left) + t.x,
      y: Number.parseFloat(pill().style.top) + t.y,
    }
  }

  /// The parts of the cluster that animate on their own clocks (the grip and
  /// the fillets), as the flight drives them. jsdom has no
  /// Web Animations, so each one is a small model of an Animation: a direction,
  /// a time, and the auto-rewind `play()` and `reverse()` do at either end.
  interface FakeAnimation {
    el: Element
    keyframes: Keyframe[]
    /// Where its active phase ends, from the timing the code passed.
    end: number
    rate: number
    time: number | null
    paused: boolean
    cancelled: boolean
  }
  function recordPartAnimations(): FakeAnimation[] {
    const made: FakeAnimation[] = []
    const rewind = (a: FakeAnimation) => {
      if (a.rate < 0 && (a.time === null || a.time <= 0)) a.time = a.end
      if (a.rate > 0 && (a.time === null || a.time >= a.end)) a.time = 0
    }
    const animate = vi.fn(function (
      this: Element,
      keyframes: Keyframe[],
      timing: KeyframeAnimationOptions,
    ) {
      const a: FakeAnimation = {
        el: this,
        keyframes,
        end: (timing.delay ?? 0) + Number(timing.duration ?? 0),
        rate: 1,
        time: null,
        paused: false,
        cancelled: false,
      }
      made.push(a)
      return {
        get playbackRate() {
          return a.rate
        },
        set playbackRate(v: number) {
          a.rate = v
        },
        get currentTime() {
          return a.time
        },
        set currentTime(v: number | null) {
          a.time = v
        },
        effect: { getComputedTiming: () => ({ endTime: a.end }) },
        reverse: () => {
          a.rate = -a.rate
          a.paused = false
          rewind(a)
        },
        play: () => {
          a.paused = false
          rewind(a)
        },
        pause: () => {
          a.paused = true
          if (a.time === null) a.time = 0
        },
        cancel: () => void (a.cancelled = true),
      } as unknown as Animation
    })
    Object.defineProperty(Element.prototype, "animate", {
      configurable: true,
      writable: true,
      value: animate,
    })
    return made
  }
  function partOf(a: FakeAnimation): string {
    const cls = a.el.getAttribute("class") ?? ""
    if (cls.includes("dux-ic-max")) return "max"
    if (cls.includes("dux-ic-min")) return "min"
    if (cls.includes("dux-pill-fillet")) return "fillet"
    if ((a.el as HTMLElement).dataset?.testid === "theater-pill-grip") return "grip"
    return "other"
  }
  /// Direction, the frame it is on, and whether it is still running.
  const motion = (a: FakeAnimation) => [partOf(a), a.rate, a.time, a.paused, a.cancelled]

  afterEach(() => {
    // @ts-expect-error jsdom has no Web Animations of its own to restore
    delete Element.prototype.animate
  })

  it("leaves the glyphs alone when the flight starts, since the press already swapped them", () => {
    // The swap belongs to the press and played on the cluster under the
    // finger; the travel starting is not a second reason to swap them.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const made = recordPartAnimations()
    const view = render(flying("detaching"))
    act(() => view.rerender(flying("floating")))
    act(() => view.rerender(flying("returning")))
    expect(made.map(partOf).filter((p) => p === "max" || p === "min")).toEqual([])
  })

  it("turns the grip around from where it is when the return turns", () => {
    // A part restarted from its first frame pops: a grip halfway gone
    // reappears. One already running has to head back the way it came, from
    // the frame on screen.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const made = recordPartAnimations()
    const view = render(flying("returning"))
    const returning = made.filter((a) => partOf(a) !== "other")
    expect(returning.map(partOf).sort()).toEqual(["grip"])
    returning.forEach((a) => (a.time = 120))

    act(() => view.rerender(flying("detaching")))
    expect(returning.map(motion)).toEqual(
      returning.map((a) => [partOf(a), -1, 120, false, false]),
    )
    // Nothing started over on top of them.
    expect(made.slice(returning.length).filter((a) => partOf(a) !== "fillet")).toEqual([])
  })

  it("holds a part the return had not started yet on the frame it shows", () => {
    // Turned before its first frame (or inside its delay), a part has not moved,
    // and its first frame is already the end the departure heads for. Reversing
    // it from there would rewind it to its LAST frame: a grip gone in one
    // frame.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const made = recordPartAnimations()
    const view = render(flying("returning"))
    const returning = made.filter((a) => partOf(a) !== "other")

    act(() => view.rerender(flying("detaching")))
    expect(returning.map((a) => [partOf(a), a.time, a.paused])).toEqual(
      returning.map((a) => [partOf(a), 0, true]),
    )
  })

  it("turns the grip around when the departure turns home, and lets the fillets go", () => {
    // The fillets belong against the band and the return never wears them, so
    // they finish fading where they are rather than growing back mid-air.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const made = recordPartAnimations()
    const view = render(flying("detaching"))
    const leaving = made.filter((a) => partOf(a) !== "other")
    expect(leaving.map(partOf).sort()).toEqual(["fillet", "fillet", "grip"])
    leaving.forEach((a) => (a.time = 90))

    act(() => view.rerender(flying("returning")))
    expect(leaving.map(motion)).toEqual(
      leaving.map((a) => [partOf(a), partOf(a) === "fillet" ? 1 : -1, 90, false, false]),
    )
    expect(made.length).toBe(leaving.length)
  })

  it("takes the fillets back from where the snap left them", () => {
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const made = recordPartAnimations()
    const view = render(flying("attaching"))
    const snapping = made.filter((a) => partOf(a) === "fillet")
    expect(snapping.length).toBe(2)
    snapping.forEach((a) => (a.time = 60))

    act(() => view.rerender(flying("detaching")))
    expect(snapping.map(motion)).toEqual(
      snapping.map(() => ["fillet", -1, 60, false, false]),
    )
  })

  /// Is this fillet animation making the fillets GROW from here on?
  function grows(a: FakeAnimation): boolean {
    const from = Number(a.keyframes[0]?.opacity ?? 0)
    const to = Number(a.keyframes.at(-1)?.opacity ?? 0)
    return !a.cancelled && !a.paused && (to - from) * a.rate > 0
  }

  /// THE RULE IN THE AIR: no tab shape flying. Every fillet is either faded
  /// out with nothing driving it, or shrinking.
  function filletsInTheAir(made: FakeAnimation[]): string[] {
    const wrong: string[] = []
    for (const el of document.querySelectorAll<SVGElement>(".dux-pill-fillet")) {
      const live = made.filter((a) => a.el === el && !a.cancelled)
      if (live.some(grows)) wrong.push("growing")
      if (live.length === 0 && el.style.opacity !== "0") {
        wrong.push(`resting at opacity '${el.style.opacity}'`)
      }
    }
    return wrong
  }

  it("flies no fillets home on a second turn that never touched the band", () => {
    // Leave, re-enter mid-return, leave again: nothing ever pulled off the
    // band on this pill, so there is no fade to finish and nothing to show.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const made = recordPartAnimations()
    const view = render(flying("returning"))
    act(() => view.rerender(flying("detaching")))
    expect(filletsInTheAir(made)).toEqual([])
    act(() => view.rerender(flying("returning")))
    expect(filletsInTheAir(made)).toEqual([])
  })

  it("never regrows the pull-off's fillets in the air, however often it turns", () => {
    // Off the band, then turned home, out, home and out again: the fade the
    // pull-off started only ever runs one way, toward gone.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const made = recordPartAnimations()
    const view = render(flying("detaching"))
    made.forEach((a) => (a.time = 90))
    for (const stage of ["returning", "detaching", "returning", "detaching"] as const) {
      act(() => view.rerender(flying(stage)))
      expect([stage, ...filletsInTheAir(made)]).toEqual([stage])
    }
  })

  it("never grows fillets in the air after a turn out of the snap", () => {
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const made = recordPartAnimations()
    const view = render(flying("attaching"))
    made.forEach((a) => (a.time = 60))
    for (const stage of ["detaching", "returning", "detaching"] as const) {
      act(() => view.rerender(flying(stage)))
      expect([stage, ...filletsInTheAir(made)]).toEqual([stage])
    }
  })

  it("turns around where it is painted after the surface changed under the return", () => {
    // The return is pinned on the coordinates it left from, but the pill's own
    // state is re-clamped when the surface changes (a soft keyboard closing, a
    // rotation, a strip row arriving). The departure that turns it around is
    // placed from that new state, so the painted transform has to be carried
    // over from the old coordinates or the pill jumps by the difference.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const view = render(flying("returning"))
    const midAir = "matrix(1, 0, 0, 1, -133, -269)"
    const before = paintedCorner(midAir)
    surfaceBox = { ...surfaceBox, height: 400 }
    act(() => playResize())
    paintMidAir({ transform: midAir, borderRadius: "24px" })
    const transforms = recordWrites(pill(), "transform")

    act(() => view.rerender(flying("detaching")))
    expect(paintedCorner(transforms[0])).toEqual(before)
    expect(transforms.at(-1)).toBe("")
  })

  it("keeps a turned departure on the current frame's coordinates while the surface resizes", () => {
    // Turned around mid-return, the departure flies while the chrome is still
    // changing the surface, so its resting point moves on every frame of it.
    // The coordinates it is painted from have to be that frame's, with no
    // React flush after the resize to rescue a late commit.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const view = render(flying("returning"))
    paintMidAir({ transform: "matrix(1, 0, 0, 1, -133, -269)", borderRadius: "24px" })
    act(() => view.rerender(flying("detaching")))
    const before = Number.parseFloat(pill().style.top)
    surfaceBox = { ...surfaceBox, height: surfaceBox.height + 40 }
    playResize()
    expect(Number.parseFloat(pill().style.top)).toBe(before + 40)
  })

  /// Where an inline `translate` puts the box, as written by the flight.
  function translateOf(value: string | undefined): { x: number; y: number } {
    const [x = 0, y = 0] = (value ?? "").split(/\s+/).map((v) => Number.parseFloat(v) || 0)
    return { x, y }
  }

  /// What the browser paints for a carry the moment it is written, and when
  /// it lands: the last `translate` entry of the transition list, started with
  /// a negative delay part-way along the flight's curve. A model of how a CSS
  /// transition runs, not of the code that wrote it.
  function carryOnScreen(written: string, transition: string) {
    const entry = transition.slice(transition.lastIndexOf("translate "))
    const ms = [...entry.matchAll(/(-?[\d.]+)ms/g)].map((m) => Number(m[1]))
    const [duration, delay = 0] = ms
    expect(entry, "a carry on another curve does not land with the travel").toContain(
      "cubic-bezier(0.2, 0, 0, 1)",
    )
    const left = 1 - flightEaseProgress(-delay / duration)
    const from = translateOf(written)
    return { x: from.x * left, y: from.y * left, landsAt: duration + delay }
  }

  it("stays where it is painted when the surface shrinks under a departure", () => {
    // A soft keyboard or a rotation re-clamps the resting corner mid-travel.
    // The travel is a transform off those coordinates, so the move has to be
    // carried and run down with the travel, or the pill jumps by the whole
    // re-clamp, or lands after it.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const now = vi.spyOn(performance, "now").mockReturnValue(1000)
    render(flying("detaching"))
    const midAir = "matrix(1, 0, 0, 1, -120, -260)"
    paintMidAir({ transform: midAir })
    const before = paintedCorner(midAir)
    const translates = recordWrites(pill(), "translate")
    // The slot has opened by now, which is the width the corner was set for.
    pillBox = { ...pillBox, width: pillBox.width + THEATER_PILL_GRIP_SLOT_PX }

    now.mockReturnValue(1100)
    surfaceBox = { ...surfaceBox, height: surfaceBox.height - 77 }
    playResize()
    const after = paintedCorner(midAir)
    expect(after).toEqual({ x: before.x, y: before.y - 77 })
    const carry = carryOnScreen(translates[0], pill().style.transition)
    expect(after.x + carry.x).toBeCloseTo(before.x, 6)
    expect(after.y + carry.y).toBeCloseTo(before.y, 6)
    expect(carry.landsAt).toBeCloseTo(FLIGHT_TRAVEL_MS - 100, 6)
    expect(translates.at(-1)).toBe("")
  })

  it("folds a second move into a carry that is still running", () => {
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const now = vi.spyOn(performance, "now").mockReturnValue(1000)
    render(flying("detaching"))
    pillBox = { ...pillBox, width: pillBox.width + THEATER_PILL_GRIP_SLOT_PX }
    now.mockReturnValue(1100)
    surfaceBox = { ...surfaceBox, height: surfaceBox.height - 77 }
    playResize()

    // Later in the travel the first carry has run part of the way down, and
    // that is what is on screen when the surface moves again.
    now.mockReturnValue(1150)
    paintMidAir({ translate: "0px 50px" })
    const translates = recordWrites(pill(), "translate")
    const top = Number.parseFloat(pill().style.top)
    surfaceBox = { ...surfaceBox, height: surfaceBox.height - 30 }
    playResize()
    expect(Number.parseFloat(pill().style.top)).toBe(top - 30)
    const carry = carryOnScreen(translates[0], pill().style.transition)
    expect(carry.x).toBeCloseTo(0, 6)
    expect(carry.y).toBeCloseTo(80, 6)
    expect(carry.landsAt).toBeCloseTo(FLIGHT_TRAVEL_MS - 150, 6)
    // One carry entry, and the travel's own transitions still listed.
    expect(pill().style.transition.match(/translate /g)?.length).toBe(1)
    expect(pill().style.transition).toContain("transform 320ms")
  })

  it.each([
    ["in the travel's last frames", FLIGHT_TRAVEL_MS - 20],
    ["after the travel has landed", FLIGHT_TRAVEL_MS + 10],
  ])("eases a re-clamp %s on a curve of its own", (_when, elapsed) => {
    // So late that the travel's own tail would run a keyboard-sized move down
    // in a frame or two, or has already run out: the carry gets a whole ease of
    // its own instead, starting from where the pill is painted.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const now = vi.spyOn(performance, "now").mockReturnValue(1000)
    render(flying("detaching"))
    pillBox = { ...pillBox, width: pillBox.width + THEATER_PILL_GRIP_SLOT_PX }
    const before = paintedCorner("")
    const translates = recordWrites(pill(), "translate")

    now.mockReturnValue(1000 + elapsed)
    surfaceBox = { ...surfaceBox, height: surfaceBox.height - 160 }
    playResize()
    const after = paintedCorner("")
    expect(after).toEqual({ x: before.x, y: before.y - 160 })
    const carry = carryOnScreen(translates[0], pill().style.transition)
    expect(after.x + carry.x).toBeCloseTo(before.x, 6)
    expect(after.y + carry.y).toBeCloseTo(before.y, 6)
    expect(carry.landsAt).toBe(FLIGHT_CARRY_MS)
    expect(translates.at(-1)).toBe("")
  })

  it("folds a move into a late carry on that carry's own clock", () => {
    // The surface keeps reporting sub-pixel moves while the grip slot opens.
    // Each one restarting the carry's ease would hold the pill on the slow
    // start of the curve for as long as they keep coming.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const now = vi.spyOn(performance, "now").mockReturnValue(1000)
    render(flying("detaching"))
    pillBox = { ...pillBox, width: pillBox.width + THEATER_PILL_GRIP_SLOT_PX }
    now.mockReturnValue(1000 + FLIGHT_TRAVEL_MS - 20)
    surfaceBox = { ...surfaceBox, height: surfaceBox.height - 160 }
    playResize()

    // Fifty milliseconds into its own ease, with 100px of it still painted.
    const box = pill()
    box.getAnimations = () =>
      [
        {
          transitionProperty: "translate",
          currentTime: 50,
          playState: "running",
          effect: { getTiming: () => ({ duration: FLIGHT_CARRY_MS, delay: 0 }) },
        },
      ] as unknown as Animation[]
    paintMidAir({ translate: "0px 100px" })
    const translates = recordWrites(box, "translate")
    now.mockReturnValue(1000 + FLIGHT_TRAVEL_MS + 30)
    surfaceBox = { ...surfaceBox, height: surfaceBox.height - 10 }
    playResize()
    const carry = carryOnScreen(translates[0], box.style.transition)
    expect(carry.y).toBeCloseTo(110, 6)
    expect(carry.landsAt).toBe(FLIGHT_CARRY_MS - 50)
  })

  it("lets a late carry finish after the pill has settled", () => {
    // The settled stage wipes the flight's inline writes, and wiping a carry
    // still running would land the rest of it in one frame.
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] })
    try {
      flapBox = { left: 300, top: 0, width: 200, height: 48 }
      const now = vi.spyOn(performance, "now").mockReturnValue(1000)
      const view = render(flying("detaching"))
      pillBox = { ...pillBox, width: pillBox.width + THEATER_PILL_GRIP_SLOT_PX }
      now.mockReturnValue(1000 + FLIGHT_TRAVEL_MS - 20)
      surfaceBox = { ...surfaceBox, height: surfaceBox.height - 160 }
      playResize()
      const translates = recordWrites(pill(), "translate")
      const written = pill().style.transition
      expect(written).toContain(`translate ${FLIGHT_CARRY_MS}ms ${FLIGHT_EASE}`)

      now.mockReturnValue(1000 + FLIGHT_TRAVEL_MS + 20)
      act(() => view.rerender(flying("floating")))
      // Not even rewritten: a browser restarts a carry's curve on that.
      expect(pill().style.transition).toBe(written)
      expect(translates.filter((t) => t !== "")).toEqual([])

      // Handed back to the stylesheet once it has landed, so the resting
      // pill's own settle applies to the next re-clamp.
      act(() => vi.advanceTimersByTime(FLIGHT_CARRY_MS))
      expect(pill().style.transition).toBe("")
    } finally {
      vi.useRealTimers()
    }
  })

  /// A settled pill with a late carry still running, 100px of it painted
  /// above the corner it is easing down to.
  function settledMidCarry(
    now: { mockReturnValue: (v: number) => unknown },
    painted = "0px -100px",
  ) {
    const view = render(flying("detaching"))
    pillBox = { ...pillBox, width: pillBox.width + THEATER_PILL_GRIP_SLOT_PX }
    now.mockReturnValue(1000 + FLIGHT_TRAVEL_MS - 20)
    surfaceBox = { ...surfaceBox, height: surfaceBox.height + 160 }
    playResize()
    now.mockReturnValue(1000 + FLIGHT_TRAVEL_MS + 30)
    act(() => view.rerender(flying("floating")))
    paintMidAir({ translate: painted })
    return {
      left: Number.parseFloat(pill().style.left),
      top: Number.parseFloat(pill().style.top),
    }
  }

  it("ends a late carry at the press and drags from where the pill is painted", () => {
    // A carry still running under a drag would move the pill away from the
    // finger for the rest of its ease.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const now = vi.spyOn(performance, "now").mockReturnValue(1000)
    const rest = settledMidCarry(now)

    down(grip(), { pointerType: "mouse", clientX: 300, clientY: 300 })
    // Handed back to the stylesheet, and held where it is painted.
    expect(pill().style.transition).toBe("")
    expect(pill().style.translate).toBe("")
    expect(pill().style.transform).toBe("translate3d(0px, -100px, 0)")

    move(300, 260)
    up(300, 260)
    expect(pill().style.transform).toBe("")
    expect(pill().style.left).toBe(`${rest.left}px`)
    expect(pill().style.top).toBe(`${rest.top - 100 - 40}px`)
  })

  it("eases on from where it is painted when a press on a carrying pill is a tap", () => {
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const now = vi.spyOn(performance, "now").mockReturnValue(1000)
    const rest = settledMidCarry(now)

    down(grip(), { pointerType: "mouse", clientX: 300, clientY: 300 })
    // The press cancelled the carry, so nothing is painted on that channel.
    vi.mocked(window.getComputedStyle).mockRestore()
    const translates = recordWrites(pill(), "translate")
    up(300, 300)
    expect(pill().style.transform).toBe("")
    expect(pill().style.top).toBe(`${rest.top}px`)
    // The painted offset, eased down from where the press held it.
    expect(translateOf(translates[0])).toEqual({ x: 0, y: -100 })
    expect(pill().style.transition).toContain(`translate ${FLIGHT_CARRY_MS}ms`)
    expect(translates.at(-1)).toBe("")
  })

  it("nudges a carrying pill from where it is painted", () => {
    // An arrow key is a move the user made, so it ends the carry the same way a
    // drag does and steps from the pill they can see.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const now = vi.spyOn(performance, "now").mockReturnValue(1000)
    const rest = settledMidCarry(now)
    const tops = recordWrites(pill(), "top")

    fireEvent.keyDown(grip(), { key: "ArrowUp" })
    expect(pill().style.transition).toBe("")
    expect(pill().style.translate).toBe("")
    // Pinned on the painted spot first, so the settle eases on from there.
    expect(tops[0]).toBe(`${rest.top - 100}px`)
    expect(pill().style.top).toBe(`${rest.top - 100 - THEATER_PILL_NUDGE_PX}px`)
  })

  it("ends a nudge of a carrying pill where its state says, even against an edge", () => {
    // Flush right with the carry painted left of the corner: the step clamps
    // straight back onto the coordinates React last rendered, so React writes
    // nothing and the painted spot the press pinned would stay on the element.
    localStorage.setItem(THEATER_PILL_POSITION_KEY, '{"x":5000,"y":5000}')
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const now = vi.spyOn(performance, "now").mockReturnValue(1000)
    const rest = settledMidCarry(now, "-10px 0px")
    const lefts = recordWrites(pill(), "left")

    fireEvent.keyDown(grip(), { key: "ArrowRight" })
    // Eased from the painted spot, and ending where the state is.
    expect(lefts[0]).toBe(`${rest.left - 10}px`)
    expect(pill().style.left).toBe(`${rest.left}px`)
    expect(pill().style.top).toBe(`${rest.top}px`)
  })

  it("carries a surface that moves on screen with the corner unchanged in it", () => {
    // A banner arriving above the pane moves the whole surface down and leaves
    // a placed pill's coordinates alone; the travel is a transform in that
    // surface, so the painted pill would drop by the banner's height at once.
    localStorage.setItem(THEATER_PILL_POSITION_KEY, '{"x":120,"y":200}')
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    vi.spyOn(performance, "now").mockReturnValue(1000)
    render(flying("detaching"))
    const translates = recordWrites(pill(), "translate")
    surfaceBox = { ...surfaceBox, top: surfaceBox.top + 40, height: surfaceBox.height - 40 }
    playResize()
    expect(pill().style.top).toBe("200px")
    const carry = carryOnScreen(translates[0], pill().style.transition)
    expect(carry.y).toBeCloseTo(-40, 6)
  })

  it("carries nothing when the surface moves its origin by as much as the re-clamp", () => {
    // The chrome collapsing above the pane grows it upward: the corner moves
    // down the surface exactly as far as the surface moves up the screen, so
    // the painted pill never moved and there is nothing to carry.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    render(flying("detaching"))
    const translates = recordWrites(pill(), "translate")
    pillBox = { ...pillBox, width: pillBox.width + THEATER_PILL_GRIP_SLOT_PX }
    surfaceBox = { ...surfaceBox, top: surfaceBox.top - 40, height: surfaceBox.height + 40 }
    playResize()
    expect(translates).toEqual([])
  })

  it("turns home where it is painted after the surface changed under the departure", () => {
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const view = render(flying("detaching"))
    surfaceBox = { ...surfaceBox, height: 400 }
    act(() => playResize())
    const midAir = "matrix(1, 0, 0, 1, -120, -260)"
    const before = paintedCorner(midAir)
    paintMidAir({ transform: midAir, borderRadius: "17px" })
    const transforms = recordWrites(pill(), "transform")

    act(() => view.rerender(flying("returning")))
    expect(paintedCorner(transforms[0])).toEqual(before)
  })

  it("turns around where it is painted when theater is left mid-departure", () => {
    // The other way round: flying out, asked back. It heads for the dock from
    // the frame it is on, and lands where any return lands.
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const view = render(flying("detaching"))
    const rest = { left: Number.parseFloat(pill().style.left), top: Number.parseFloat(pill().style.top) }
    const midAir = "matrix(1, 0, 0, 1, -120, -260)"
    paintMidAir({ transform: midAir, borderRadius: "17px" })
    const transforms = recordWrites(pill(), "transform")

    act(() => view.rerender(flying("returning")))
    expect(transforms[0]).toBe(midAir)
    expect(transforms.at(-1)).toBe(
      `translate(${300 - rest.left}px, ${0 - rest.top}px)`,
    )
    // Pinned on the rest it was flying out to, which the transform is relative to.
    expect(pill().style.left).toBe(`${rest.left}px`)
    expect(pill().style.top).toBe(`${rest.top}px`)
    // The shape it had reached, eased on to the capsule rather than snapped.
    expect(pill().style.transition).toContain("border-radius")
  })

  it("falls back to the corner while a fresh pill has nothing to place it", () => {
    // A pane that remounts mid-return mounts a pill with no coordinates of its
    // own, and the flight has not written any yet. Without the fallback that is
    // an absolutely positioned box with no insets at all: the overlay's top-left
    // corner, in front of the terminal.
    surfaceBox = { left: 0, top: 0, width: 0, height: 0 }
    render(flying("returning"))
    expect(pill().className).toContain("right-3.5")
    expect(pill().className).toContain("bottom-3.5")
  })

  it("re-runs the flight for a pill that mounts in the middle of one", () => {
    pillBox = { left: 566, top: 538, width: 220, height: 48 }
    flapBox = { left: 200, top: 4, width: 220, height: 48 }
    const view = render(flying("returning"))
    // An agent switch mid-flight remounts the pane, and the overlay with it.
    act(() =>
      view.rerender(
        <TheaterPill
          key="remounted"
          target={mobileTarget}
          session={session([tab({ id: "s1" })])}
          flight="returning"
        />,
      ),
    )
    expect(pill().style.left).toBe("566px")
    expect(pill().style.transform).toBe("translate(-366px, -534px)")
  })

  it("flies in the colour of the band it is leaving, not the strip's", () => {
    // A single-tab agent, or anyone who hid the top bar, has a flap hanging off
    // the plain background. A flight pinned to the tab strip's tone popped the
    // wrong colour for a frame at both ends of the journey.
    retireDock()
    retireDock = mountDock("var(--background)")
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const view = render(flying("detaching"))
    expect(pill().style.getPropertyValue(FLAP_FILL_VAR)).toBe(
      "var(--background)",
    )
    // And the same colour on the way back in, read off the dock it is landing
    // on rather than remembered from the way out.
    act(() => view.rerender(flying("attaching")))
    expect(pill().style.getPropertyValue(FLAP_FILL_VAR)).toBe(
      "var(--background)",
    )
    // Nothing writes an inline background any more: the pill's own surface
    // class paints the published fill, so the two ends of the journey are the
    // same value and there is no colour morph left to get wrong.
    expect(pill().style.backgroundColor).toBe("")
    expect(pill().className).toContain("dux-pill-surface")
  })

  it("keeps the band's colour once it has settled, with the flap gone", () => {
    // THE SETTLED PILL WEARS THE BAND'S COLOUR TOO. The resting stage used to
    // drop the property with everything else the flight wrote, which repainted
    // a plain-band pill in the strip's tone one commit after it landed; and the
    // flap is unmounted for the whole floating stage, so the value has to
    // survive its unmount rather than be re-read from a dock that is gone.
    retireDock()
    retireDock = mountDock("var(--background)")
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const view = render(flying("detaching"))
    retireDock()
    retireDock = () => {}
    act(() => view.rerender(flying("floating")))
    expect(pill().style.getPropertyValue(FLAP_FILL_VAR)).toBe(
      "var(--background)",
    )
  })

  it("lets go of a flight whose pill is unmounted under it", () => {
    flapBox = { left: 300, top: 0, width: 200, height: 48 }
    const view = render(flying("detaching"))
    expect(() => view.unmount()).not.toThrow()
  })

  it("flies nothing at all when there is no dock to measure", () => {
    // The reduced-motion answer, and the answer for a page that opened in
    // theater: with no flap on screen the cluster simply appears.
    retireDock()
    retireDock = () => {}
    render(flying("detaching"))
    expect(pill().style.transform).toBe("")
    expect(pill().style.transition).toBe("")
  })
})
