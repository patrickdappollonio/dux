// @vitest-environment jsdom
//
// The select-text mode, driven through the real pane, its menu and its
// action cluster. Only what cannot run here is stubbed: xterm (a canvas), the
// socket (no network) and layout (jsdom measures nothing), so the hold, the
// overlay, the copy text and every way out are the real code.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import {
  act,
  cleanup,
  createEvent,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react"
import { useState } from "react"

import type { DuxState } from "@/lib/store"
import { resetPtyOwnerEpochs } from "@/lib/ptyOwnership"
import { toastText } from "@/test/toastText"

const COLS = 10
const ROWS = 3
// The cell is 10px square: `.xterm-screen` is 100 by 30 for 10 by 3 cells.
const SCREEN = { left: 8, top: 8, width: 100, height: 30 }
// The font's own advance, narrower than the cell, so the letter-spacing has work to do.
const ADVANCE = 6

type StubLine = { text: string; isWrapped: boolean }

/// A screen of 10 columns: a line that wraps onto the second row, then a row
/// with a wide glyph between two letters.
const SCREEN_LINES: StubLine[] = [
  { text: "abcdefghij", isWrapped: false },
  { text: "klm", isWrapped: true },
  { text: "x 中y", isWrapped: false },
]

/// The buffer line xterm's public API hands out, with `中` taking two cells.
function stubLine(line: StubLine) {
  const cells: { chars: string; width: number }[] = []
  for (const ch of line.text) {
    if (ch === "中") {
      cells.push({ chars: ch, width: 2 }, { chars: "", width: 0 })
    } else cells.push({ chars: ch, width: 1 })
  }
  while (cells.length < COLS) cells.push({ chars: "", width: 1 })
  return {
    length: COLS,
    isWrapped: line.isWrapped,
    getCell: (x: number) => {
      const cell = cells[x]
      return cell && { getChars: () => cell.chars, getWidth: () => cell.width }
    },
  }
}

class TermStub {
  static instances: TermStub[] = []
  /// While set, write callbacks wait for `pumpWrites`, the way xterm parses later.
  static deferWrites = false
  private pending: (() => void)[] = []
  options: Record<string, unknown>
  constructor(options?: Record<string, unknown>) {
    this.options = { ...options }
    TermStub.instances.push(this)
  }
  rows = ROWS
  cols = COLS
  textarea: HTMLTextAreaElement = document.createElement("textarea")
  element: HTMLDivElement = document.createElement("div")
  /// Everything written to xterm, in order, with the empty flushes left out.
  writes: string[] = []
  buffer = {
    active: {
      type: "normal",
      viewportY: 0,
      getLine: (y: number) => (SCREEN_LINES[y] ? stubLine(SCREEN_LINES[y]) : undefined),
    },
  }
  modes = {
    mouseTrackingMode: "none",
    applicationCursorKeysMode: false,
    bracketedPasteMode: false,
  }
  parser = {
    registerOscHandler() {
      return { dispose() {} }
    },
  }
  unicode = { activeVersion: "6", register() {} }
  loadAddon() {}
  open(parent: HTMLElement) {
    const screenEl = document.createElement("div")
    screenEl.className = "xterm-screen"
    this.element.appendChild(screenEl)
    parent.appendChild(this.element)
    parent.appendChild(this.textarea)
  }
  onResize() {
    return { dispose() {} }
  }
  onData() {
    return { dispose() {} }
  }
  onBinary() {
    return { dispose() {} }
  }
  attachCustomWheelEventHandler() {}
  attachCustomKeyEventHandler() {}
  focus() {}
  getSelection() {
    return ""
  }
  select() {}
  selectAll() {}
  scrollLines() {}
  scrollToBottom() {}
  clearSelection() {}
  reset() {}
  paste() {}
  write(data: string | Uint8Array, cb?: () => void) {
    const text = typeof data === "string" ? data : new TextDecoder().decode(data)
    if (text !== "") this.writes.push(text)
    if (!cb) return
    if (TermStub.deferWrites) this.pending.push(cb)
    else cb()
  }
  pumpWrites() {
    const due = this.pending
    this.pending = []
    due.forEach((cb) => cb())
  }
  hasSelection() {
    return false
  }
  dispose() {}
}

class FitStub {
  fit() {}
  proposeDimensions() {
    return { rows: ROWS, cols: COLS }
  }
}

class FakePtySocket {
  static instances: FakePtySocket[] = []
  url: string
  private handshook = false
  connect = vi.fn(() => {
    if (this.handshook) return
    this.handshook = true
    this.onConn("connecting")
    this.onConn("open")
    this.onOpen()
    this.onConnected("42", null)
  })
  close = vi.fn()
  dispose = vi.fn()
  sendResize = vi.fn(() => true)
  sendInput = vi.fn()
  sendBeat = vi.fn(() => true)
  sendShown = vi.fn(() => true)
  sendUnviewed = vi.fn(() => true)
  onScreen: () => boolean = () => true
  onBeat: (n: number) => void = () => {}
  dropForRetry = vi.fn()
  resumeNow = vi.fn()
  park = vi.fn()
  isOpen = true
  replayGeneration: number | null = null
  onConnected: (id: string, owner?: string | null) => void = () => {}
  onPtyGrid: () => void = () => {}
  onOpen: () => void = () => {}
  onReconnecting: () => void = () => {}
  onConn: (state: string) => void = () => {}
  bytesCb: ((b: Uint8Array) => void) | null = null
  onBytes = (cb: (b: Uint8Array) => void): void => {
    this.bytesCb = cb
  }
  shouldRetry: () => boolean = () => true
  onGone: () => void = () => {}
  constructor(url: string) {
    this.url = url
    FakePtySocket.instances.push(this)
  }
}

vi.mock("@xterm/xterm", () => ({ Terminal: TermStub }))
vi.mock("@xterm/addon-fit", () => ({ FitAddon: FitStub }))
const toasts: string[] = []
vi.mock("sonner", () => {
  const record = (body: unknown) => {
    toasts.push(toastText(body))
    return "id"
  }
  return {
    toast: Object.assign(record, {
      success: record,
      info: record,
      warning: record,
      error: record,
      loading: record,
      dismiss: vi.fn(),
      getToasts: () => [],
    }),
  }
})
const copied: string[] = []
vi.mock("@/lib/clipboard", () => ({
  copyToClipboard: async (text: string) => {
    copied.push(text)
    return true
  },
}))
vi.mock("@/lib/suppressViewerReports", async (importOriginal) => {
  const actual =
    await importOriginal<typeof import("@/lib/suppressViewerReports")>()
  return { ...actual, suppressViewerReports: () => {} }
})
vi.mock("@/components/MacroPopover", () => ({ MacroPopover: () => null }))
const uploadDroppedFile = vi.fn()
vi.mock("@/lib/fileDropApi", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/fileDropApi")>()
  return { ...actual, uploadDroppedFile: (...a: unknown[]) => uploadDroppedFile(...a) }
})
vi.mock("@/lib/ptySocket", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/ptySocket")>()
  return { ...actual, PtySocket: FakePtySocket }
})

/// The pane's resize holds and releases, each with what the terminal had been
/// written by then, and the output holds its terminals were mounted with.
const resizeCalls: { call: string; writes: string[] }[] = []
const mountedHolds: unknown[] = []
/// While set, the hold's word that the screen has settled waits in `unsettled`
/// until a test passes it on.
let settleByHand = false
const unsettled: (() => void)[] = []
let lifecyclePorts: { outputHoldRef?: { current: unknown } } | null = null
vi.mock("@/components/terminal/resizeCoordinator", async (importOriginal) => {
  const actual =
    await importOriginal<typeof import("@/components/terminal/resizeCoordinator")>()
  const record = (call: string) =>
    resizeCalls.push({ call, writes: [...(TermStub.instances.at(-1)?.writes ?? [])] })
  return {
    ...actual,
    createResizeCoordinator: (deps: Parameters<typeof actual.createResizeCoordinator>[0]) => {
      const coord = actual.createResizeCoordinator(deps)
      return {
        ...coord,
        setHolding: (held: boolean, holder: Parameters<typeof coord.setHolding>[1]) => {
          record(`setHolding ${held} ${holder}`)
          coord.setHolding(held, holder)
        },
        flushHeld: () => {
          record("flushHeld")
          coord.flushHeld()
        },
      }
    },
  }
})
vi.mock("@/components/terminal/attachReplay", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/components/terminal/attachReplay")>()
  return {
    ...actual,
    createAttachReplay: (deps: Parameters<typeof actual.createAttachReplay>[0]) => {
      const attach = actual.createAttachReplay(deps)
      const hold = attach.outputHold.hold
      attach.outputHold.hold = (settled) =>
        hold(
          settled &&
            (() => {
              if (settleByHand) unsettled.push(settled)
              else settled()
            }),
        )
      mountedHolds.push(attach.outputHold)
      return attach
    },
  }
})
vi.mock("@/components/terminal/useTerminalLifecycle", async (importOriginal) => {
  const actual =
    await importOriginal<typeof import("@/components/terminal/useTerminalLifecycle")>()
  return {
    ...actual,
    useTerminalLifecycle: (...args: Parameters<typeof actual.useTerminalLifecycle>) => {
      lifecyclePorts = args[1]
      actual.useTerminalLifecycle(...args)
    },
  }
})

let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  return {
    ...actual,
    useDux: () => ({ ...mockState, composeDrafts: actual.useDux().composeDrafts }),
    getSnapshot: () => ({ ...actual.getSnapshot(), theater: mockState.theater }),
  }
})

/// The ResizeObserver the pane's box is watched with, so a test can change the box.
const observers: { cb: () => void; targets: Element[] }[] = []

let touch = true
let fits = true
// The font's advance for every character, which a late font changes.
let advance = ADVANCE

function installStubs() {
  const mem = new Map<string, string>()
  vi.stubGlobal("localStorage", {
    getItem: (k: string) => mem.get(k) ?? null,
    setItem: (k: string, v: string) => void mem.set(k, String(v)),
    removeItem: (k: string) => void mem.delete(k),
    clear: () => mem.clear(),
  })
  vi.stubGlobal("fetch", vi.fn(() => Promise.reject(new Error("no network in tests"))))
  vi.stubGlobal(
    "matchMedia",
    vi.fn((query: string) => ({
      matches: query === "(pointer: coarse)" ? touch : false,
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => false,
    })),
  )
  vi.stubGlobal(
    "ResizeObserver",
    class {
      entry: { cb: () => void; targets: Element[] }
      constructor(cb: () => void) {
        this.entry = { cb, targets: [] }
        observers.push(this.entry)
      }
      observe(el: Element) {
        this.entry.targets.push(el)
      }
      unobserve() {}
      disconnect() {
        this.entry.targets = []
      }
    },
  )
}

const rect = (left: number, top: number, width: number, height: number) =>
  ({ left, top, width, height, right: left + width, bottom: top + height, x: left, y: top }) as DOMRect

/// Layout as a browser would give it: the screen's box, and an overlay item as
/// wide as its text, letter-spacing included in a run of several characters
/// only when the font lays runs out to their cells.
function layout(this: HTMLElement): DOMRect {
  if (this.classList.contains("xterm-screen")) {
    return rect(SCREEN.left, SCREEN.top, SCREEN.width, SCREEN.height)
  }
  if (this.dataset.kind !== undefined) {
    const obeyed = fits || (this.textContent ?? "").length === 1
    const spacing = obeyed ? parseFloat(this.style.letterSpacing || "0") : 0
    // When runs miss, a narrow letter, so single characters need spacing of their own.
    const text = this.textContent ?? ""
    const width = [...text].reduce((sum, ch) => sum + (!fits && ch === "i" ? 3 : advance) + spacing, 0)
    return rect(0, 0, width, 10)
  }
  return rect(0, 0, 0, 0)
}

installStubs()
const { TerminalPane, TerminalStack } = await import("./TerminalPane")
const { PaneMenu, PANE_MENU_AGENT_LABEL } = await import("./PaneMenu")
const { FlapToggle, MobileActionFlap } = await import("./MobileActionFlap")
const { TheaterPill } = await import("./TheaterPill")
const { FLAP_HIDDEN_KEY, readFlapHidden, setFlapHidden, resetFlapHiddenForTests } =
  await import("@/lib/flapHidden")
const { paneMacroTargetFor } = await import("@/lib/paneMacroTarget")
const { SELECT_SETTLE_MS, SELECT_START_MS } = await import("./terminal/useSelectTextMode")
const { resetPaneSelectModes } = await import("@/lib/paneSelectMode")
const { OUTPUT_HOLD_CAP_BYTES } = await import("./terminal/attachReplay")

function makeState(): DuxState {
  const tab = (id: string, order: number) => ({
    id,
    provider: "claude",
    order,
    working: false,
    has_output: true,
    has_live_process: true,
  })
  return {
    conn: "open",
    spine: {
      projects: [{ id: "p1", name: "dux" }],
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
          tabs: [tab("s1", 0), tab("tab-2", 1)],
          has_output: true,
          working: false,
        },
      ],
      terminals: [],
      sidebar: { groups: [], agentless_start: null },
    },
    bootstrap: {
      title: "dux",
      dux_version: "v1",
      show_changes_pane: false,
      always_show_tab_strip: false,
      available_providers: ["claude"],
      agent_tabs_max: 20,
      status_clear_seconds: 6,
      compose_bar: "auto",
      mobile_accessory_bar: true,
      file_drop_max_bytes: 0,
      upload_pasted_text_chars: 1000,
    },
    offline: false,
    terminalEpoch: 0,
    theater: false,
    createTabInFlight: [],
    changes: null,
  } as unknown as DuxState
}

const target = { kind: "agent" as const, sessionId: "s1", tabId: "s1" }

/// The pane with its header menu and the phone's flap (or, in theater, the
/// pill) beside it, the way the app draws them, attached and drawing its first screen.
function renderPane(id = "s1", cluster: "flap" | "pill" = "flap") {
  const session = mockState.spine!.sessions[0]
  const view = (paneId: string) => (
    <>
      <TerminalPane kind="agent" id={paneId} sessionId="s1" />
      <PaneMenu
        subject={{ kind: "agent", session }}
        pane={{ ...target, tabId: paneId }}
        appearance="header"
        settingsDrill={false}
      />
      {cluster === "flap" ? (
        <MobileActionFlap
          target={{ ...target, tabId: paneId }}
          subject={{ kind: "agent", session }}
          band="plain"
        />
      ) : (
        <TheaterPill target={{ ...target, tabId: paneId }} session={session} />
      )}
    </>
  )
  const result = render(view(id))
  landScreen()
  return { ...result, switchTo: (next: string) => {
    result.rerender(view(next))
    landScreen()
  } }
}

const pty = () => FakePtySocket.instances.at(-1)!
const term = () => TermStub.instances.at(-1)!

function landScreen() {
  act(() => pty().bytesCb?.(new TextEncoder().encode("screen")))
}

/// Opens the header's menu, the first of the two anchors drawn, or the
/// cluster's, the second.
async function openMenu(anchor: "header" | "cluster" = "header") {
  fireEvent.click(screen.getAllByLabelText(PANE_MENU_AGENT_LABEL)[anchor === "header" ? 0 : 1])
  await screen.findByRole("menu")
}

function menuItem(name: string) {
  return screen.queryAllByRole("menuitem").find((item) => item.textContent === name) ?? null
}

async function enterSelectMode() {
  await openMenu()
  fireEvent.click(menuItem("Select text")!)
}

const messageBox = () => screen.getByRole("textbox", { name: "Message" })

/// Lets a closing menu finish and hand focus back.
async function settle() {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 50))
  })
  await waitFor(() => expect(screen.queryByRole("menu")).toBeNull())
}

/// A touch on `el` as a browser delivers it: an inert subtree is not hit, so
/// the touch lands on what lies under it.
function touchAt(el: Element) {
  const inertRoot = el.closest("[inert]")
  const hit = inertRoot ? inertRoot.parentElement! : el
  const point = { clientX: 10, clientY: 10 }
  fireEvent.touchStart(hit, { touches: [point] })
  fireEvent.touchEnd(hit, { touches: [], changedTouches: [point] })
}

const desktopWidth = window.innerWidth
function phone() {
  Object.defineProperty(window, "innerWidth", { value: 500, configurable: true })
}

const overlay = () => document.querySelector<HTMLElement>("[data-testid='select-text-overlay']")

/// A press on a menu's backdrop laid over the whole page, open or fading out,
/// at a point over `under`. Returns the backdrop.
function pressOnBackdrop({ closed, under }: { closed: boolean; under: Element }): HTMLElement {
  const backdrop = document.createElement("div")
  backdrop.setAttribute("data-slot", "dropdown-menu-backdrop")
  backdrop.setAttribute(closed ? "data-closed" : "data-open", "")
  document.body.appendChild(backdrop)
  const stack: Element[] = [backdrop]
  for (let el: Element | null = under; el !== null; el = el.parentElement) stack.push(el)
  document.elementsFromPoint = () => stack
  fireEvent.pointerDown(backdrop, { pointerType: "touch", clientX: 150, clientY: 520 })
  return backdrop
}
const host = () => document.querySelector<HTMLElement>("[data-debug-box='xterm-host']")!

function output(text: string) {
  act(() => pty().bytesCb?.(new TextEncoder().encode(text)))
}

/// Selects from `from` to `to`, each a text node offset inside the overlay item
/// that starts at that row and column.
function selectInOverlay(from: [number, number, number], to: [number, number, number]) {
  const node = ([row, col]: [number, number, number]) =>
    overlay()!.querySelector(`[data-row="${row}"] [data-col="${col}"]`)!.firstChild!
  const range = document.createRange()
  range.setStart(node(from), from[2])
  range.setEnd(node(to), to[2])
  const selection = window.getSelection()!
  selection.removeAllRanges()
  selection.addRange(range)
}

/// Held output was let go, and the overlay and the inert host are gone.
function expectLeft(held: string) {
  expect(overlay()).toBeNull()
  expect(host().hasAttribute("inert")).toBe(false)
  expect(term().writes).toContain(held)
}

let spanRect: PropertyDescriptor | undefined

beforeEach(() => {
  FakePtySocket.instances = []
  TermStub.instances = []
  resizeCalls.length = 0
  mountedHolds.length = 0
  settleByHand = false
  unsettled.length = 0
  lifecyclePorts = null
  toasts.length = 0
  copied.length = 0
  uploadDroppedFile.mockReset()
  observers.length = 0
  touch = true
  fits = true
  advance = ADVANCE
  TermStub.deferWrites = false
  resetFlapHiddenForTests()
  mockState = makeState()
  installStubs()
  resetPtyOwnerEpochs()
  resetPaneSelectModes()
  spanRect = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "getBoundingClientRect")
  Object.defineProperty(HTMLElement.prototype, "getBoundingClientRect", {
    configurable: true,
    value: layout,
  })
})

afterEach(() => {
  Reflect.deleteProperty(document, "elementsFromPoint")
  vi.useRealTimers()
  cleanup()
  Object.defineProperty(window, "innerWidth", { value: desktopWidth, configurable: true })
  window.getSelection()?.removeAllRanges()
  if (spanRect) Object.defineProperty(HTMLElement.prototype, "getBoundingClientRect", spanRect)
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
})

describe("the way in", () => {
  it("is a Select text entry in the pane's menu on a device with touch", async () => {
    renderPane()
    await openMenu()
    expect(menuItem("Select text")).not.toBeNull()
  })

  it("is a Select text entry in the pane's menu on a computer with no touch too", async () => {
    touch = false
    renderPane()
    await openMenu()
    expect(menuItem("Select text")).not.toBeNull()
  })

  it("is absent while the terminal is under a cover", async () => {
    render(<TerminalPane kind="agent" id="s1" sessionId="s1" />)
    // No screen has landed yet, so the attaching cover is up.
    render(
      <PaneMenu
        subject={{ kind: "agent", session: mockState.spine!.sessions[0] }}
        pane={target}
        appearance="header"
        settingsDrill={false}
      />,
    )
    await openMenu()
    expect(menuItem("Select text")).toBeNull()
  })

  it("is absent under the take-over card", async () => {
    renderPane()
    act(() => pty().onConnected("42", "someone-else"))
    await openMenu()
    expect(menuItem("Select text")).toBeNull()
  })
})

describe("entering", () => {
  it("holds the output, says so, and lays the screen's text over the terminal", async () => {
    renderPane()
    await enterSelectMode()

    expect(toasts.filter((t) => t.startsWith("Output is paused"))).toHaveLength(1)
    output("later")
    expect(term().writes).not.toContain("later")

    const layer = overlay()!
    // Beside the terminal's container, never inside it, and placed on its screen.
    expect(screen.getByTestId("terminal-container").contains(layer)).toBe(false)
    expect(layer.parentElement).toBe(host().parentElement)
    expect(layer.style.left).toBe(`${SCREEN.left}px`)
    expect(layer.style.width).toBe(`${SCREEN.width}px`)
    // The terminal's own font, as the pane configured it.
    const probe = document.createElement("div")
    probe.style.fontFamily = String(term().options.fontFamily)
    expect(layer.style.fontFamily).toBe(probe.style.fontFamily)
    expect(layer.style.fontSize).toBe(`${term().options.fontSize}px`)
    // dux's own gestures and xterm's mouse reports cannot fire under it.
    expect(host().hasAttribute("inert")).toBe(true)

    const row0 = layer.querySelector("[data-row='0']")!
    expect(row0.children).toHaveLength(1)
    const run = row0.children[0] as HTMLElement
    expect(run.dataset.kind).toBe("run")
    expect(run.textContent).toBe("abcdefghij")
    // The cell is 10px and the font's advance 6px.
    expect(run.style.letterSpacing).toBe("4px")
    const row2 = Array.from(layer.querySelector("[data-row='2']")!.children) as HTMLElement[]
    expect(row2.map((el) => [el.dataset.kind, el.textContent])).toEqual([
      ["run", "x "],
      ["glyph", "中"],
      ["run", "y"],
    ])
    // Side by side on the grid: each item as wide as its cells, and the wide
    // glyph spaced to its two cells (one 6px character in 20px).
    expect(row2.map((el) => [el.style.width, el.style.marginLeft])).toEqual([
      ["20px", ""],
      ["20px", ""],
      ["10px", ""],
    ])
    expect(row2[1].style.letterSpacing).toBe("14px")
  })

  it("lays a row out as single items when its runs miss their cells", async () => {
    fits = false
    renderPane()
    await enterSelectMode()
    const row0 = Array.from(overlay()!.querySelector("[data-row='0']")!.children) as HTMLElement[]
    expect(row0).toHaveLength(10)
    expect(row0.every((el) => el.dataset.kind === "glyph")).toBe(true)
    expect(row0.map((el) => el.style.width)).toEqual(Array(10).fill("10px"))
    // Each character's text, and so its highlight, fills its whole cell.
    expect(row0.map((el) => el.getBoundingClientRect().width)).toEqual(Array(10).fill(10))
    // Each character is spaced for its own advance: the narrow "i" gets more.
    expect(row0.map((el) => el.style.letterSpacing)).toEqual(
      ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"].map((ch) => (ch === "i" ? "7px" : "4px")),
    )
  })

  it("measures again when the fonts finish loading while the mode is on", async () => {
    const fonts = Object.assign(new EventTarget(), { ready: Promise.resolve() })
    const removed = vi.spyOn(fonts, "removeEventListener")
    Object.defineProperty(document, "fonts", { value: fonts, configurable: true })
    try {
      renderPane()
      await enterSelectMode()
      const run = () => overlay()!.querySelector<HTMLElement>("[data-row='0'] > [data-kind='run']")!
      expect(run().style.letterSpacing).toBe("4px")
      advance = 8
      act(() => {
        fonts.dispatchEvent(new Event("loadingdone"))
      })
      expect(run().style.letterSpacing).toBe("2px")
      expect(removed).not.toHaveBeenCalled()
      fireEvent.click(screen.getByTestId("pane-select-done"))
      expect(overlay()).toBeNull()
      expect(removed).toHaveBeenCalledWith("loadingdone", expect.any(Function))
    } finally {
      Reflect.deleteProperty(document, "fonts")
    }
  })

  it("forwards nothing to a program that tracks the mouse", async () => {
    renderPane()
    term().modes.mouseTrackingMode = "any"
    // The press dux replays at xterm, which xterm would encode for the program.
    const replayed: string[] = []
    term().element.addEventListener("mousedown", () => replayed.push("mousedown"))
    // Out of the mode, a tap on the terminal reaches the program.
    touchAt(screen.getByTestId("terminal-container"))
    expect(replayed).toEqual(["mousedown"])
    replayed.length = 0

    await enterSelectMode()
    // The overlay covers the screen; the padding around it is the terminal's.
    touchAt(screen.getByTestId("terminal-container"))
    touchAt(overlay()!.querySelector("[data-row='0'] [data-col='0']")!)
    expect(replayed).toEqual([])
  })

  it("shows the paused notice only once the screen is read", async () => {
    renderPane()
    TermStub.deferWrites = true
    await enterSelectMode()
    expect(overlay()).toBeNull()
    expect(toasts.some((t) => t.startsWith("Output is paused"))).toBe(false)
    act(() => term().pumpWrites())
    expect(overlay()).not.toBeNull()
    expect(toasts.filter((t) => t.startsWith("Output is paused"))).toHaveLength(1)
  })

  it("reads the screen only once the hold says what it paused is drawn", async () => {
    renderPane()
    settleByHand = true
    await enterSelectMode()
    expect(overlay()).toBeNull()
    expect(toasts.some((t) => t.startsWith("Output is paused"))).toBe(false)
    act(() => unsettled.splice(0).forEach((settled) => settled()))
    expect(overlay()).not.toBeNull()
    expect(toasts.filter((t) => t.startsWith("Output is paused"))).toHaveLength(1)
  })

  it("is off again, and says so, when the hold does not settle in time", async () => {
    renderPane()
    settleByHand = true
    await openMenu()
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] })
    try {
      fireEvent.click(menuItem("Select text")!)
      expect(host().hasAttribute("inert")).toBe(true)
      act(() => void vi.advanceTimersByTime(SELECT_START_MS - 1))
      expect(host().hasAttribute("inert")).toBe(true)
      expect(toasts.some((t) => t.startsWith("Select text could not start"))).toBe(false)
      act(() => void vi.advanceTimersByTime(1))
    } finally {
      vi.useRealTimers()
    }
    expect(host().hasAttribute("inert")).toBe(false)
    expect(toasts.some((t) => t.startsWith("Select text could not start"))).toBe(true)
    output("later")
    expect(term().writes).toContain("later")
    // A word that comes after giving up draws nothing.
    act(() => unsettled.splice(0).forEach((settled) => settled()))
    expect(overlay()).toBeNull()
  })

  it("is off again, and says so without advice it cannot keep, when another device takes over before the screen is read", async () => {
    renderPane()
    settleByHand = true
    await enterSelectMode()
    act(() => pty().onConnected("42", "someone-else"))
    const said = toasts.filter((t) => t.startsWith("Select text could not start"))
    expect(said).toHaveLength(1)
    expect(said[0]).toContain("taken over by another device")
    expect(said[0]).not.toContain("could not be read")
    expect(said[0]).not.toContain("in a moment")
    act(() => unsettled.splice(0).forEach((settled) => settled()))
    expect(overlay()).toBeNull()
  })

  it("is off again, and says so, when the screen cannot be read", async () => {
    renderPane()
    term().element.querySelector(".xterm-screen")!.remove()
    await enterSelectMode()
    expect(overlay()).toBeNull()
    expect(host().hasAttribute("inert")).toBe(false)
    expect(toasts.some((t) => t.startsWith("Output is paused"))).toBe(false)
    expect(toasts.some((t) => t.startsWith("Select text could not start"))).toBe(true)
    output("later")
    expect(term().writes).toContain("later")
  })

  it("is off again, and says so, when the pane has no output hold", async () => {
    renderPane()
    lifecyclePorts!.outputHoldRef!.current = null
    await enterSelectMode()
    expect(overlay()).toBeNull()
    expect(host().hasAttribute("inert")).toBe(false)
    expect(toasts.some((t) => t.startsWith("Select text could not start"))).toBe(true)
  })

  it.each([
    ["drops", () => pty().onReconnecting()],
    ["reopens", () => pty().onOpen()],
  ])("is off again, and says so, when the connection %s before the screen is read", async (_, cut) => {
    renderPane()
    settleByHand = true
    await enterSelectMode()
    expect(host().hasAttribute("inert")).toBe(true)
    act(() => cut())
    expect(host().hasAttribute("inert")).toBe(false)
    expect(toasts.filter((t) => t.startsWith("Select text could not start"))).toHaveLength(1)
    act(() => unsettled.splice(0).forEach((settled) => settled()))
    expect(overlay()).toBeNull()
  })
})

describe("entering on a phone", () => {
  it.each(["flap", "pill"] as const)(
    "stays on when the %s's menu turns it on, wherever focus is handed back",
    async (cluster) => {
      phone()
      mockState.theater = cluster === "pill"
      renderPane("s1", cluster)
      // dux puts focus in the message box on attach.
      act(() => messageBox().focus())
      await openMenu("cluster")
      fireEvent.click(menuItem("Select text")!)
      await settle()
      expect(overlay()).not.toBeNull()
      act(() => messageBox().focus())
      expect(overlay()).not.toBeNull()
      expect(screen.getByTestId("pane-select-done")).toBeTruthy()
    },
  )

  it("shows a folded flap's Copy and Done, then folds it again, without changing the saved choice", async () => {
    phone()
    setFlapHidden(true)
    const writes = vi.spyOn(Storage.prototype, "setItem")
    renderPane()
    expect(screen.getByTestId("mobile-action-flap").hasAttribute("inert")).toBe(true)
    await enterSelectMode()
    expect(screen.getByTestId("mobile-action-flap").hasAttribute("inert")).toBe(false)
    expect(screen.getByTestId("pane-select-done")).toBeTruthy()
    expect(readFlapHidden()).toBe(true)
    expect(writes).not.toHaveBeenCalled()
    fireEvent.click(screen.getByTestId("pane-select-done"))
    expect(screen.getByTestId("mobile-action-flap").hasAttribute("inert")).toBe(true)
    expect(readFlapHidden()).toBe(true)
  })

  it("folds a folded flap again when entering fails", async () => {
    phone()
    setFlapHidden(true)
    renderPane()
    term().element.querySelector(".xterm-screen")!.remove()
    await enterSelectMode()
    expect(screen.getByTestId("mobile-action-flap").hasAttribute("inert")).toBe(true)
    expect(readFlapHidden()).toBe(true)
  })
})

describe("copying", () => {
  it("gives the phone's own Copy a wrapped line as one line", async () => {
    renderPane()
    await enterSelectMode()
    selectInOverlay([0, 0, 2], [1, 0, 2])
    const setData = vi.fn()
    const event = createEvent.copy(overlay()!, { clipboardData: { setData } })
    fireEvent(overlay()!, event)
    expect(setData).toHaveBeenCalledWith("text/plain", "cdefghijkl")
    expect(event.defaultPrevented).toBe(true)
  })

  it("copies the same text with the Copy control, then leaves", async () => {
    renderPane()
    await enterSelectMode()
    output("later")
    selectInOverlay([0, 0, 2], [2, 2, 1])
    fireEvent.click(screen.getByTestId("pane-select-copy"))
    expect(copied).toEqual(["cdefghijklm\nx 中"])
    expectLeft("later")
    await act(async () => {})
    expect(toasts.some((t) => t.startsWith("Copied the selected text"))).toBe(true)
  })

  it("copies what was selected when the finger went down on Copy", async () => {
    renderPane()
    await enterSelectMode()
    selectInOverlay([0, 0, 2], [0, 0, 5])
    const control = screen.getByTestId("pane-select-copy")
    fireEvent.pointerDown(control, { pointerType: "touch" })
    // The phone collapses the page's selection before the click.
    window.getSelection()!.removeAllRanges()
    fireEvent.click(control, { detail: 1 })
    expect(copied).toEqual(["cde"])
    expect(overlay()).toBeNull()
  })

  it("copies the selection as it is at a keyboard Copy, after a press that never became a click", async () => {
    renderPane()
    await enterSelectMode()
    selectInOverlay([0, 0, 2], [0, 0, 5])
    const control = screen.getByTestId("pane-select-copy")
    // The finger slides off Copy.
    fireEvent.pointerDown(control, { pointerType: "touch" })
    fireEvent.pointerCancel(control, { pointerType: "touch" })
    selectInOverlay([0, 0, 0], [0, 0, 2])
    fireEvent.click(control, { detail: 0 })
    expect(copied).toEqual(["ab"])
  })

  it("stays in the mode and says why when nothing is selected", async () => {
    renderPane()
    await enterSelectMode()
    fireEvent.click(screen.getByTestId("pane-select-copy"))
    expect(copied).toEqual([])
    expect(overlay()).not.toBeNull()
    expect(toasts.some((t) => t.startsWith("Nothing is selected"))).toBe(true)
  })

  it("puts Copy and Done in the cluster in place of its other controls, beside its menu", async () => {
    renderPane()
    expect(screen.queryByTestId("pane-select-done")).toBeNull()
    expect(screen.getByTestId("pane-theater-toggle")).toBeTruthy()
    const clusterMenu = screen.getAllByLabelText(PANE_MENU_AGENT_LABEL)[1]
    await enterSelectMode()
    expect(screen.getByTestId("pane-select-done")).toBeTruthy()
    expect(screen.queryByTestId("pane-theater-toggle")).toBeNull()
    expect(screen.getAllByLabelText(PANE_MENU_AGENT_LABEL)[1]).toBe(clusterMenu)
  })

  it("selects the whole of a wrapped line on a triple-click, and copies it as one line with no line break after it", async () => {
    renderPane()
    await enterSelectMode()
    const press = createEvent.mouseDown(overlay()!.querySelector('[data-row="1"] [data-col="0"]')!, {
      detail: 3,
    })
    fireEvent(overlay()!.querySelector('[data-row="1"] [data-col="0"]')!, press)
    // The browser's own triple-click would select only the row pressed.
    expect(press.defaultPrevented).toBe(true)
    fireEvent.click(screen.getByTestId("pane-select-copy"))
    expect(copied).toEqual(["abcdefghijklm"])
  })

  describe("a triple-click", () => {
    const original = SCREEN_LINES.map((line) => ({ ...line }))
    afterEach(() => SCREEN_LINES.splice(0, SCREEN_LINES.length, ...original))

    async function tripleClick(row: number) {
      renderPane()
      await enterSelectMode()
      const el = overlay()!.querySelector(`[data-row="${row}"]`)!
      const press = createEvent.mouseDown(el.firstElementChild ?? el, { detail: 3 })
      fireEvent(el.firstElementChild ?? el, press)
      return press
    }

    it("on the first row of a wrapped line takes the rows it wraps onto", async () => {
      await tripleClick(0)
      fireEvent.click(screen.getByTestId("pane-select-copy"))
      expect(copied).toEqual(["abcdefghijklm"])
    })

    it("on the first row takes no row above it, whatever the line above it is", async () => {
      SCREEN_LINES[0].isWrapped = true
      await tripleClick(0)
      fireEvent.click(screen.getByTestId("pane-select-copy"))
      expect(copied).toEqual(["abcdefghijklm"])
    })

    it("on the last row takes only the rows that are on screen, though the line goes on below", async () => {
      SCREEN_LINES.push({ text: "zz", isWrapped: true })
      const press = await tripleClick(2)
      expect(press.defaultPrevented).toBe(true)
      fireEvent.click(screen.getByTestId("pane-select-copy"))
      expect(copied).toEqual(["x 中y"])
    })

    it("on an empty row selects nothing and breaks nothing", async () => {
      SCREEN_LINES[2] = { text: "", isWrapped: false }
      const press = await tripleClick(2)
      expect(press.defaultPrevented).toBe(true)
      fireEvent.click(screen.getByTestId("pane-select-copy"))
      expect(copied).toEqual([])
      expect(overlay()).not.toBeNull()
    })
  })

  it("keeps the line break a selection that ends where a later row starts covers", async () => {
    renderPane()
    await enterSelectMode()
    const range = document.createRange()
    range.setStart(overlay()!.querySelector('[data-row="1"] [data-col="0"]')!.firstChild!, 0)
    range.setEnd(overlay()!.querySelector('[data-row="2"] [data-col="0"]')!.firstChild!, 0)
    window.getSelection()!.removeAllRanges()
    window.getSelection()!.addRange(range)
    fireEvent.click(screen.getByTestId("pane-select-copy"))
    expect(copied).toEqual(["klm\n"])
  })

  it("copies a selection of one line break as that line break", async () => {
    renderPane()
    await enterSelectMode()
    const range = document.createRange()
    range.setStart(overlay()!.querySelector('[data-row="1"] [data-col="0"]')!.firstChild!, 3)
    range.setEnd(overlay()!.querySelector('[data-row="2"]')!, 0)
    window.getSelection()!.removeAllRanges()
    window.getSelection()!.addRange(range)
    fireEvent.click(screen.getByTestId("pane-select-copy"))
    expect(copied).toEqual(["\n"])
    expect(toasts.some((t) => t.startsWith("Nothing is selected"))).toBe(false)
  })

  it("confirms the browser's own Copy on a computer", async () => {
    touch = false
    renderPane()
    await enterSelectMode()
    selectInOverlay([0, 0, 2], [0, 0, 5])
    fireEvent(overlay()!, createEvent.copy(overlay()!, { clipboardData: { setData: vi.fn() } }))
    expect(toasts.filter((t) => t.startsWith("Copied the selected text"))).toHaveLength(1)
    expect(overlay()).not.toBeNull()
  })

  it("leaves the confirmation of the device's own Copy to a device with touch", async () => {
    renderPane()
    await enterSelectMode()
    selectInOverlay([0, 0, 2], [0, 0, 5])
    fireEvent(overlay()!, createEvent.copy(overlay()!, { clipboardData: { setData: vi.fn() } }))
    expect(toasts.some((t) => t.startsWith("Copied"))).toBe(false)
  })

  it.each([
    ["Ctrl+Shift+c", { ctrlKey: true, shiftKey: true, code: "KeyC", keyCode: 67 }],
    ["Ctrl+Insert", { ctrlKey: true, code: "Insert", keyCode: 45 }],
  ])("copies the selection on %s, says so, and stays in the mode", async (_name, chord) => {
    touch = false
    renderPane()
    await enterSelectMode()
    selectInOverlay([0, 0, 2], [1, 0, 2])
    const event = createEvent.keyDown(document.body, { key: "C", ...chord })
    fireEvent(document.body, event)
    expect(event.defaultPrevented).toBe(true)
    expect(copied).toEqual(["cdefghijkl"])
    await act(async () => {})
    expect(toasts.filter((t) => t.startsWith("Copied the selected text"))).toHaveLength(1)
    expect(overlay()).not.toBeNull()
  })

  describe("a selection with no text, from the end of a wrapped row to the start of its continuation", () => {
    async function enterWithEmptySelection() {
      renderPane()
      await enterSelectMode()
      selectInOverlay([0, 0, 10], [1, 0, 0])
    }

    it("is nothing selected for the Copy control, which writes nothing and stays", async () => {
      await enterWithEmptySelection()
      fireEvent.click(screen.getByTestId("pane-select-copy"))
      await act(async () => {})
      expect(copied).toEqual([])
      expect(overlay()).not.toBeNull()
      expect(toasts.some((t) => t.startsWith("Nothing is selected"))).toBe(true)
      expect(toasts.some((t) => t.startsWith("Copied"))).toBe(false)
    })

    it("is nothing selected for the browser's own Copy, which is left to the browser and not confirmed", async () => {
      touch = false
      await enterWithEmptySelection()
      const setData = vi.fn()
      const event = createEvent.copy(overlay()!, { clipboardData: { setData } })
      fireEvent(overlay()!, event)
      expect(setData).not.toHaveBeenCalled()
      expect(event.defaultPrevented).toBe(false)
      expect(toasts.some((t) => t.startsWith("Copied"))).toBe(false)
    })

    it("is nothing selected for a copy chord, which writes nothing and stays", async () => {
      touch = false
      await enterWithEmptySelection()
      fireEvent.keyDown(document.body, {
        key: "C",
        ctrlKey: true,
        shiftKey: true,
        code: "KeyC",
        keyCode: 67,
      })
      await act(async () => {})
      expect(copied).toEqual([])
      expect(overlay()).not.toBeNull()
      expect(toasts.some((t) => t.startsWith("Copied"))).toBe(false)
    })

    it("leaves a drag out of the selection as the browser filled it", async () => {
      await enterWithEmptySelection()
      const data = new Map([["text/plain", "x"]])
      const dataTransfer = {
        setData: (type: string, value: string) => void data.set(type, value),
        clearData: () => data.clear(),
      }
      fireEvent(overlay()!, createEvent.dragStart(overlay()!, { dataTransfer }))
      expect(Object.fromEntries(data)).toEqual({ "text/plain": "x" })
    })
  })

  it("keeps a copy chord from the browser and says why when nothing is selected", async () => {
    touch = false
    renderPane()
    await enterSelectMode()
    const event = createEvent.keyDown(document.body, {
      key: "C",
      ctrlKey: true,
      shiftKey: true,
      code: "KeyC",
      keyCode: 67,
    })
    fireEvent(document.body, event)
    expect(event.defaultPrevented).toBe(true)
    expect(copied).toEqual([])
    expect(toasts.some((t) => t.startsWith("Nothing is selected"))).toBe(true)
  })

  it("gives text dragged out of the selection a wrapped line as one line, in every flavour it carries", async () => {
    renderPane()
    await enterSelectMode()
    selectInOverlay([0, 0, 2], [1, 0, 2])
    // The browser has filled the drag with the overlay's rows before the page sees it.
    const data = new Map([
      ["text/plain", "cdefghij\nkl"],
      ["text/html", '<div data-row="0">cdefghij</div><div data-row="1">kl</div>'],
    ])
    const dataTransfer = {
      setData: (type: string, value: string) => void data.set(type, value),
      clearData: (type?: string) => (type === undefined ? data.clear() : void data.delete(type)),
    }
    fireEvent(overlay()!, createEvent.dragStart(overlay()!, { dataTransfer }))
    expect(Object.fromEntries(data)).toEqual({ "text/plain": "cdefghijkl" })
  })
})

describe("leaving", () => {
  async function entered() {
    const pane = renderPane()
    await enterSelectMode()
    output("later")
    expect(overlay()).not.toBeNull()
    return pane
  }

  it("on Done", async () => {
    await entered()
    fireEvent.click(screen.getByTestId("pane-select-done"))
    expectLeft("later")
  })

  it("on Done selecting text in the header's menu", async () => {
    await entered()
    await openMenu()
    fireEvent.click(menuItem("Done selecting text")!)
    expectLeft("later")
  })

  it("on Escape", async () => {
    await entered()
    fireEvent.keyDown(document.body, { key: "Escape" })
    expectLeft("later")
  })

  it("on a press into the message box", async () => {
    await entered()
    fireEvent.pointerDown(messageBox(), { pointerType: "touch" })
    expectLeft("later")
  })

  it("on the keyboard moving into the message box with Tab, as a press there does, and leaves focus there", async () => {
    await entered()
    fireEvent.keyDown(document.body, { key: "Tab", code: "Tab", keyCode: 9 })
    act(() => messageBox().focus())
    expectLeft("later")
    expect(document.activeElement).toBe(messageBox())
    fireEvent.keyUp(messageBox(), { key: "Tab", code: "Tab", keyCode: 9 })
  })

  it("on a press over the message box that the fading menu's backdrop takes, which focuses it", async () => {
    await entered()
    const press = pressOnBackdrop({ closed: true, under: messageBox() })
    try {
      expectLeft("later")
      expect(document.activeElement).toBe(messageBox())
    } finally {
      press.remove()
    }
  })

  it("on a press over the message box's padding that the fading backdrop takes, which focuses it", async () => {
    await entered()
    const press = pressOnBackdrop({ closed: true, under: messageBox().parentElement! })
    try {
      expectLeft("later")
      expect(document.activeElement).toBe(messageBox())
    } finally {
      press.remove()
    }
  })

  it("on a press over a key of the key row that the fading backdrop takes, which is still sent", async () => {
    await entered()
    pty().sendInput.mockClear()
    const press = pressOnBackdrop({ closed: true, under: screen.getByRole("button", { name: "Tab" }) })
    try {
      expectLeft("later")
      const sent = pty().sendInput.mock.calls.map(([b]) => new TextDecoder().decode(b as Uint8Array))
      expect(sent).toEqual(["\t"])
    } finally {
      press.remove()
    }
  })

  it("on a press over Send that the fading backdrop takes, which still sends", async () => {
    await entered()
    fireEvent.change(messageBox(), { target: { value: "hi" } })
    pty().sendInput.mockClear()
    const press = pressOnBackdrop({ closed: true, under: screen.getByRole("button", { name: "Send" }) })
    try {
      expectLeft("later")
      expect(pty().sendInput).toHaveBeenCalled()
      expect(messageBox()).toHaveProperty("value", "")
    } finally {
      press.remove()
    }
  })

  it("on a key of the terminal key row, which still reaches the program", async () => {
    await entered()
    fireEvent.click(screen.getByRole("button", { name: "Tab" }))
    expectLeft("later")
    expect(pty().sendInput).toHaveBeenCalled()
  })

  it("on the message box's Send, which still sends", async () => {
    await entered()
    fireEvent.change(messageBox(), { target: { value: "hi" } })
    fireEvent.click(screen.getByRole("button", { name: "Send" }), { detail: 0 })
    expectLeft("later")
    expect(pty().sendInput).toHaveBeenCalled()
  })

  it("on folding the flap with its toggle", async () => {
    phone()
    await entered()
    render(<FlapToggle still />)
    fireEvent.click(screen.getByRole("button", { name: "Hide actions" }))
    expectLeft("later")
  })

  it("on Escape in the message box, which is not sent", async () => {
    await entered()
    pty().sendInput.mockClear()
    fireEvent.keyDown(messageBox(), { key: "Escape" })
    expectLeft("later")
    expect(pty().sendInput).not.toHaveBeenCalled()
  })

  it("on another key the message box forwards, which still reaches the program", async () => {
    await entered()
    pty().sendInput.mockClear()
    fireEvent.keyDown(messageBox(), { key: "F2" })
    expectLeft("later")
    const sent = pty().sendInput.mock.calls.map(([b]) => new TextDecoder().decode(b as Uint8Array))
    expect(sent).toEqual(["\x1bOQ"])
  })

  it("on a macro sent to the terminal, which still reaches the program", async () => {
    await entered()
    const bytes = new TextEncoder().encode("macro")
    act(() => void paneMacroTargetFor("s1")!.send!(bytes))
    expectLeft("later")
    expect(pty().sendInput).toHaveBeenCalledWith(bytes)
  })

  it("on a dropped file, whose path still reaches the program", async () => {
    mockState.bootstrap!.compose_bar = "never"
    mockState.bootstrap!.file_drop_max_bytes = 1024
    uploadDroppedFile.mockResolvedValue({
      path: "/tmp/p1/shot.png",
      saved_name: "shot.png",
      requested_name: "shot.png",
      folder: "/tmp/p1",
      folder_label: "~/p1",
      renamed: false,
    })
    await entered()
    const pasted = vi.spyOn(term(), "paste")
    const pane = screen.getByTestId("terminal-container").closest(".group")!
    const files = [new File(["x"], "shot.png", { type: "image/png" })]
    await act(async () => {
      fireEvent.drop(pane, { dataTransfer: { types: ["Files"], files, dropEffect: "none" } })
      for (let i = 0; i < 4; i++) await Promise.resolve()
    })
    expect(pasted).toHaveBeenCalledWith("/tmp/p1/shot.png ")
    expectLeft("later")
  })

  it("on switching tab", async () => {
    const pane = await entered()
    const before = term()
    pane.switchTo("tab-2")
    expect(overlay()).toBeNull()
    expect(before.writes).toContain("later")
  })

  it("on a reconnect", async () => {
    await entered()
    act(() => pty().onReconnecting())
    expectLeft("later")
  })

  it("on the take-over card", async () => {
    await entered()
    act(() => pty().onConnected("42", "someone-else"))
    // The host stays inert, now for the card.
    expect(overlay()).toBeNull()
    expect(term().writes).toContain("later")
  })

  it("on the page being hidden", async () => {
    await entered()
    Object.defineProperty(document, "visibilityState", { value: "hidden", configurable: true })
    try {
      act(() => void document.dispatchEvent(new Event("visibilitychange")))
      expectLeft("later")
    } finally {
      Object.defineProperty(document, "visibilityState", { value: "visible", configurable: true })
    }
  })

  it("on the pane's box changing size once the page has settled", async () => {
    await entered()
    const watching = observers.filter((o) => o.targets.includes(host()))
    const now = performance.now()
    vi.spyOn(performance, "now").mockReturnValue(now + SELECT_SETTLE_MS)
    Object.defineProperty(host(), "clientHeight", { value: 200, configurable: true })
    act(() => watching.forEach((o) => o.cb()))
    expectLeft("later")
  })

  it("on too much output queuing, and says so", async () => {
    await entered()
    act(() => pty().bytesCb?.(new Uint8Array(OUTPUT_HOLD_CAP_BYTES + 1).fill(0x61)))
    expect(overlay()).toBeNull()
    expect(host().hasAttribute("inert")).toBe(false)
    expect(toasts.some((t) => t.startsWith("So much output arrived"))).toBe(true)
  })
})

describe("focus once the mode ends", () => {
  /// Enters the mode, then watches the terminal's focus from the moment it is on.
  async function entered() {
    renderPane()
    await enterSelectMode()
    output("later")
    const focus = vi.fn()
    term().focus = focus
    return focus
  }

  describe("on a computer with no touch", () => {
    beforeEach(() => {
      touch = false
    })

    it("goes back to the terminal on Escape", async () => {
      const focus = await entered()
      fireEvent.keyDown(document.body, { key: "Escape" })
      expectLeft("later")
      expect(focus).toHaveBeenCalled()
    })

    it("goes back to the terminal on Done selecting text in the header's menu", async () => {
      const focus = await entered()
      await openMenu()
      fireEvent.click(menuItem("Done selecting text")!)
      expectLeft("later")
      expect(focus).toHaveBeenCalled()
    })

    it("goes back to the terminal on Copy", async () => {
      const focus = await entered()
      selectInOverlay([0, 0, 2], [0, 0, 5])
      fireEvent.click(screen.getByTestId("pane-select-copy"))
      expect(copied).toEqual(["cde"])
      expectLeft("later")
      expect(focus).toHaveBeenCalled()
    })

    it("stays where the macro picker puts it when a macro ends the mode", async () => {
      const focus = await entered()
      act(() => void paneMacroTargetFor("s1")!.send!(new TextEncoder().encode("macro")))
      expectLeft("later")
      expect(focus).not.toHaveBeenCalled()
    })
  })

  it("stays where it is on Escape on a device with touch, where it would raise the keyboard", async () => {
    const focus = await entered()
    fireEvent.keyDown(document.body, { key: "Escape" })
    expectLeft("later")
    expect(focus).not.toHaveBeenCalled()
  })
})

describe("staying in the mode", () => {
  async function entered() {
    renderPane()
    await enterSelectMode()
    expect(overlay()).not.toBeNull()
  }

  it("through a size change while the page settles, measuring later changes from where it settled", async () => {
    await entered()
    const watching = observers.filter((o) => o.targets.includes(host()))
    // The keyboard that was up goes away and the pane grows.
    Object.defineProperty(host(), "clientHeight", { value: 300, configurable: true })
    act(() => watching.forEach((o) => o.cb()))
    expect(overlay()).not.toBeNull()
    const now = performance.now()
    vi.spyOn(performance, "now").mockReturnValue(now + SELECT_SETTLE_MS)
    act(() => watching.forEach((o) => o.cb()))
    expect(overlay()).not.toBeNull()
    Object.defineProperty(host(), "clientHeight", { value: 200, configurable: true })
    act(() => watching.forEach((o) => o.cb()))
    expect(overlay()).toBeNull()
  })

  it("while Escape closes a menu, then leaves on the next", async () => {
    await entered()
    await openMenu()
    fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" })
    await settle()
    expect(overlay()).not.toBeNull()
    fireEvent.keyDown(document.body, { key: "Escape" })
    expect(overlay()).toBeNull()
  })

  it("while Escape goes to a text field", async () => {
    await entered()
    const field = document.createElement("input")
    document.body.appendChild(field)
    try {
      fireEvent.keyDown(field, { key: "Escape" })
      expect(overlay()).not.toBeNull()
    } finally {
      field.remove()
    }
  })

  it("while Escape ends a composition", async () => {
    await entered()
    fireEvent.keyDown(document.body, { key: "Escape", isComposing: true })
    fireEvent.keyDown(document.body, { key: "Escape", keyCode: 229 })
    expect(overlay()).not.toBeNull()
  })

  it("on a press on a fading backdrop away from the message box", async () => {
    await entered()
    const press = pressOnBackdrop({ closed: true, under: host() })
    try {
      expect(overlay()).not.toBeNull()
    } finally {
      press.remove()
    }
  })

  it("on a press over the message box that an open menu's backdrop takes to close it", async () => {
    await entered()
    const press = pressOnBackdrop({ closed: false, under: messageBox() })
    try {
      expect(overlay()).not.toBeNull()
    } finally {
      press.remove()
    }
  })

  it("when the keyboard moves with Tab into a text field outside the pane, as a press there does", async () => {
    await entered()
    const field = document.createElement("input")
    document.body.appendChild(field)
    try {
      fireEvent.keyDown(document.body, { key: "Tab", code: "Tab", keyCode: 9 })
      act(() => field.focus())
      fireEvent.keyUp(field, { key: "Tab", code: "Tab", keyCode: 9 })
      expect(overlay()).not.toBeNull()
      fireEvent.keyDown(field, { key: "Escape" })
      expect(overlay()).not.toBeNull()
    } finally {
      field.remove()
    }
  })

  it("when focus lands in the message box with no press", async () => {
    await entered()
    act(() => messageBox().focus())
    expect(overlay()).not.toBeNull()
  })

  it("while Escape closes a dialog", async () => {
    await entered()
    const dialog = document.createElement("div")
    dialog.setAttribute("role", "dialog")
    document.body.appendChild(dialog)
    try {
      fireEvent.keyDown(dialog, { key: "Escape" })
      expect(overlay()).not.toBeNull()
    } finally {
      dialog.remove()
    }
  })

  it("when another browser tab folds its flap", async () => {
    phone()
    await entered()
    act(() => {
      window.dispatchEvent(new StorageEvent("storage", { key: FLAP_HIDDEN_KEY, newValue: "1" }))
    })
    expect(readFlapHidden()).toBe(true)
    expect(overlay()).toBeNull()
    expect(host().hasAttribute("inert")).toBe(false)
  })

  it("on folding a flap that entering had unfolded", async () => {
    phone()
    setFlapHidden(true)
    renderPane()
    await enterSelectMode()
    render(<FlapToggle still />)
    fireEvent.click(screen.getByRole("button", { name: "Hide actions" }))
    expect(overlay()).toBeNull()
    expect(host().hasAttribute("inert")).toBe(false)
    expect(screen.getByTestId("mobile-action-flap").hasAttribute("inert")).toBe(true)
  })

  it("when the flap folds in theater, where the pill holds Copy and Done", async () => {
    phone()
    mockState.theater = true
    renderPane("s1", "pill")
    await enterSelectMode()
    expect(overlay()).not.toBeNull()
    expect(readFlapHidden()).toBe(false)
    act(() => setFlapHidden(true))
    expect(readFlapHidden()).toBe(true)
    expect(overlay()).not.toBeNull()
  })
})

// An agent and its terminal split on screen: the mode lives on the part typing
// goes to, which the header's Copy and Done and its menu act on.
describe("an agent and its terminal on screen together", () => {
  const dock = { kind: "terminal" as const, terminalId: "t1", owner: { kind: "session" as const, sessionId: "s1" } }

  function SplitPage() {
    const [typing, setTyping] = useState("t1")
    const session = mockState.spine!.sessions[0]
    return (
      <>
        <TerminalStack
          parts={[
            { slot: "agent", kind: "agent", id: "s1", sessionId: "s1" },
            { slot: "dock", kind: "terminal", id: "t1", owner: dock.owner },
          ]}
          typingTarget={typing}
          onChooseTypingTarget={setTyping}
        />
        <PaneMenu
          subject={{ kind: "agent", session }}
          pane={typing === "s1" ? target : dock}
          appearance="header"
          settingsDrill={false}
        />
        <PaneMenu subject={{ kind: "agent", session }} settingsDrill={false} />
      </>
    )
  }

  function renderSplit() {
    render(<SplitPage />)
    for (const socket of FakePtySocket.instances) {
      act(() => socket.bytesCb?.(new TextEncoder().encode("screen")))
    }
  }
  const part = (id: string) => document.querySelector(`[data-stack-part="${id}"]`)!
  const overlayIn = (id: string) => part(id).querySelector("[data-testid='select-text-overlay']")

  beforeEach(() => {
    touch = false
  })

  it("ends the mode when a press makes the other part the typing target", async () => {
    renderSplit()
    fireEvent.pointerDown(part("s1"))
    await openMenu("header")
    fireEvent.click(menuItem("Select text")!)
    expect(overlayIn("s1")).not.toBeNull()
    expect(overlayIn("t1")).toBeNull()
    fireEvent.pointerDown(part("t1"))
    expect(overlay()).toBeNull()
  })

  it("ends the mode when the keyboard moves into the other part with no press", async () => {
    renderSplit()
    fireEvent.pointerDown(part("s1"))
    await openMenu("header")
    fireEvent.click(menuItem("Select text")!)
    await settle()
    expect(overlayIn("s1")).not.toBeNull()
    act(() => part("t1").querySelector("textarea")!.focus())
    expect(overlay()).toBeNull()
  })

  it("makes the part the row's menu turns the mode on in the typing target, whose header menu leaves it", async () => {
    renderSplit()
    await openMenu("cluster")
    fireEvent.click(menuItem("Select text")!)
    await settle()
    expect(overlayIn("s1")).not.toBeNull()
    expect(overlayIn("t1")).toBeNull()
    await openMenu("header")
    expect(menuItem("Done selecting text")).not.toBeNull()
    fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" })
    await settle()
    fireEvent.keyDown(document.body, { key: "Escape" })
    expect(overlay()).toBeNull()
  })

  it("keeps the keyboard out of the message box when the row's menu makes the agent's part the typing target", async () => {
    mockState.bootstrap!.compose_bar = "always"
    renderSplit()
    await openMenu("cluster")
    fireEvent.click(menuItem("Select text")!)
    await settle()
    expect(overlayIn("s1")).not.toBeNull()
    expect(messageBox()).toBeTruthy()
    expect(document.activeElement).not.toBe(messageBox())
    selectInOverlay([0, 0, 2], [1, 0, 2])
    const at = document.activeElement ?? document.body
    const chord = createEvent.keyDown(at, { key: "C", ctrlKey: true, shiftKey: true, code: "KeyC", keyCode: 67 })
    fireEvent(at, chord)
    expect(chord.defaultPrevented).toBe(true)
    expect(copied).toEqual(["cdefghijkl"])
    fireEvent.keyDown(at, { key: "Escape" })
    expect(overlay()).toBeNull()
  })
})

describe("the terminal's wiring of the hold", () => {
  it("holds resizes as the select holder, and lets them go once the held output is written", async () => {
    renderPane()
    await enterSelectMode()
    output("later")
    fireEvent.click(screen.getByTestId("pane-select-done"))
    const select = resizeCalls.filter(
      ({ call }, i) => call.endsWith(" select") || resizeCalls[i - 1]?.call.endsWith("false select"),
    )
    expect(select.map(({ call }) => call)).toEqual([
      "setHolding true select",
      "setHolding false select",
      "flushHeld",
    ])
    expect(select[0].writes).not.toContain("later")
    expect(select[1].writes).toContain("later")
  })

  it("hands the pane its terminal's hold at mount and takes it back at teardown", () => {
    const pane = renderPane()
    const ref = lifecyclePorts!.outputHoldRef!
    expect(ref.current).toBe(mountedHolds.at(-1))
    pane.switchTo("tab-2")
    expect(mountedHolds).toHaveLength(2)
    expect(ref.current).toBe(mountedHolds[1])
    pane.unmount()
    expect(ref.current).toBeNull()
  })
})
