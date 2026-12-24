// @vitest-environment jsdom
//
// The touch select-text mode, driven through the real pane, its menu and its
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
} from "@testing-library/react"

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
    cb?.()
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
vi.mock("@/lib/ptySocket", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/ptySocket")>()
  return { ...actual, PtySocket: FakePtySocket }
})

/// The pane's resize holds and releases, each with what the terminal had been
/// written by then, and the output holds its terminals were mounted with.
const resizeCalls: { call: string; writes: string[] }[] = []
const mountedHolds: unknown[] = []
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
  }
})

/// The ResizeObserver the pane's box is watched with, so a test can change the box.
const observers: { cb: () => void; targets: Element[] }[] = []

let touch = true
let fits = true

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
/// wide as its text, letter-spacing included only when the font obeys it.
function layout(this: HTMLElement): DOMRect {
  if (this.classList.contains("xterm-screen")) {
    return rect(SCREEN.left, SCREEN.top, SCREEN.width, SCREEN.height)
  }
  if (this.dataset.kind !== undefined) {
    const spacing = fits ? parseFloat(this.style.letterSpacing || "0") : 0
    return rect(0, 0, (this.textContent ?? "").length * (ADVANCE + spacing), 10)
  }
  return rect(0, 0, 0, 0)
}

installStubs()
const { TerminalPane } = await import("./TerminalPane")
const { PaneMenu, PANE_MENU_AGENT_LABEL } = await import("./PaneMenu")
const { MobileActionFlap } = await import("./MobileActionFlap")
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

/// The pane with its header menu and the phone's flap beside it, the way the
/// app draws them, attached and drawing its first screen.
function renderPane(id = "s1") {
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
      <MobileActionFlap
        target={{ ...target, tabId: paneId }}
        subject={{ kind: "agent", session }}
        band="plain"
      />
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

async function openMenu() {
  // The header's menu, the first of the two anchors drawn.
  fireEvent.click(screen.getAllByLabelText(PANE_MENU_AGENT_LABEL)[0])
  await screen.findByRole("menu")
}

function menuItem(name: string) {
  return screen.queryAllByRole("menuitem").find((item) => item.textContent === name) ?? null
}

async function enterSelectMode() {
  await openMenu()
  fireEvent.click(menuItem("Select text")!)
}

const overlay = () => document.querySelector<HTMLElement>("[data-testid='select-text-overlay']")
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
  lifecyclePorts = null
  toasts.length = 0
  copied.length = 0
  observers.length = 0
  touch = true
  fits = true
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
  cleanup()
  window.getSelection()?.removeAllRanges()
  if (spanRect) Object.defineProperty(HTMLElement.prototype, "getBoundingClientRect", spanRect)
  vi.unstubAllGlobals()
})

describe("the way in", () => {
  it("is a Select text entry in the pane's menu on a device with touch", async () => {
    renderPane()
    await openMenu()
    expect(menuItem("Select text")).not.toBeNull()
  })

  it("is absent on a device with no touch", async () => {
    touch = false
    renderPane()
    await openMenu()
    expect(menuItem("Select text")).toBeNull()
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

    expect(toasts.some((t) => t.startsWith("Output is paused"))).toBe(true)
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
    expect(row2[1].style.left).toBe("20px")
    expect(row2[1].style.width).toBe("20px")
  })

  it("lays a row out as single items when its runs miss their cells", async () => {
    fits = false
    renderPane()
    await enterSelectMode()
    const row0 = Array.from(overlay()!.querySelector("[data-row='0']")!.children) as HTMLElement[]
    expect(row0).toHaveLength(10)
    expect(row0.every((el) => el.dataset.kind === "glyph")).toBe(true)
    expect(row0[3].style.left).toBe("30px")
  })

  it("forwards nothing to a program that tracks the mouse", async () => {
    renderPane()
    term().modes.mouseTrackingMode = "any"
    await enterSelectMode()
    const run = overlay()!.querySelector("[data-row='0'] [data-col='0']")!
    fireEvent.pointerDown(run, { pointerType: "touch" })
    fireEvent.mouseDown(run)
    fireEvent.mouseUp(run)
    fireEvent.click(run)
    expect(pty().sendInput).not.toHaveBeenCalled()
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

  it("stays in the mode and says why when nothing is selected", async () => {
    renderPane()
    await enterSelectMode()
    fireEvent.click(screen.getByTestId("pane-select-copy"))
    expect(copied).toEqual([])
    expect(overlay()).not.toBeNull()
    expect(toasts.some((t) => t.startsWith("Nothing is selected"))).toBe(true)
  })

  it("swaps the cluster for Copy and Done while it is on", async () => {
    renderPane()
    expect(screen.queryByTestId("pane-select-done")).toBeNull()
    expect(screen.getByTestId("pane-theater-toggle")).toBeTruthy()
    await enterSelectMode()
    expect(screen.getByTestId("pane-select-done")).toBeTruthy()
    expect(screen.queryByTestId("pane-theater-toggle")).toBeNull()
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

  it("on focusing the message box", async () => {
    await entered()
    const messageBox = screen.getAllByRole("textbox").find((el) => el !== term().textarea)!
    act(() => messageBox.focus())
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

  it("on the pane's box changing size", async () => {
    await entered()
    const watching = observers.filter((o) => o.targets.includes(host()))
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
