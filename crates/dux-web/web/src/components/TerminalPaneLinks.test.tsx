// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { act, cleanup, render } from "@testing-library/react"

import type { DuxState } from "@/lib/store"
import type { ConnState } from "@/lib/types"
import type { Terminal as XTerm } from "@xterm/xterm"

import { activateLinkAtPoint } from "@/lib/termlink"
import { markDuxReplay } from "@/lib/termreplay"
import { installTerminalStubs } from "@/test/bootStubs"

// Unlike TerminalPane.test.tsx, this file mounts the pane against the REAL
// @xterm/xterm. The bug it guards lives in the seam between xterm's Linkifier
// and the pane's `linkHandler.activate`, and a stubbed Terminal has no Linkifier
// at all, so a stub could only ever re-assert the stub. jsdom lays nothing out
// and has no canvas, so the few measurements xterm needs are forced below; every
// other part of the path (the OSC 8 parser, the OSC link service, the link
// provider, the mouse-to-cell conversion, the mouseup handler) is the real one.

class FitStub {
  activate() {}
  dispose() {}
  fit() {}
}

class FakePtySocket {
  static instances: FakePtySocket[] = []
  url: string
  // The first connect opens and answers with a handshake naming nobody as the
  // driver, in the real socket's order, so a foregrounded pane drives as soon as
  // it mounts.
  static autoHandshake = true
  private handshook = false
  connect = vi.fn(() => {
    if (FakePtySocket.autoHandshake && !this.handshook) {
      this.handshook = true
      this.onConn("connecting")
      this.onConn("open")
      this.onOpen()
      this.onConnected("42", null)
    }
  })
  close = vi.fn()
  // The pane's teardown DISPOSES rather than closes: a socket whose pane is
  // gone must lose its wake listeners too.
  dispose = vi.fn()
  // The real socket answers whether the frame actually went on the wire; a test
  // models a dropped frame (a socket mid-reconnect) by returning false.
  sendResize = vi.fn(() => true)
  sendInput = vi.fn()
  // THE ONE PERIODIC FRAME, and the three page-lifecycle entry points the base
  // class grew with it. Answering `true` means "it went on the wire", which is
  // what starts the heartbeat's answer deadline.
  sendBeat = vi.fn(() => true)
  onBeat: (n: number) => void = () => {}
  dropForRetry = vi.fn()
  resumeNow = vi.fn()
  park = vi.fn()
  isOpen = true
  onConnected: (id: string) => void = () => {}
  onOpen: () => void = () => {}
  onReconnecting: () => void = () => {}
  onConn: (state: ConnState) => void = () => {}
  bytesCb: ((b: Uint8Array) => void) | null = null
  onBytes = (cb: (b: Uint8Array) => void) => {
    this.bytesCb = cb
  }
  shouldRetry: () => boolean = () => true
  onGone: () => void = () => {}
  constructor(url: string) {
    this.url = url
    FakePtySocket.instances.push(this)
  }
}

vi.mock("@xterm/addon-fit", () => ({ FitAddon: FitStub }))
// The REAL xterm, with every constructed terminal recorded: the force-selection
// test has to ask xterm itself what it selected, and its selection model is not
// reachable from the DOM.
const terminals: XTerm[] = []
vi.mock("@xterm/xterm", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@xterm/xterm")>()
  class RecordingTerminal extends actual.Terminal {
    constructor(options?: ConstructorParameters<typeof actual.Terminal>[0]) {
      super(options)
      terminals.push(this)
    }
  }
  return { ...actual, Terminal: RecordingTerminal }
})
// Set by one test to attach the link handling's listeners after the drag
// selection's, the reverse of the pane's own order.
let linksAttachLast = false
vi.mock("./terminal/linkPress", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./terminal/linkPress")>()
  return {
    ...actual,
    createLinkPress: (deps: Parameters<typeof actual.createLinkPress>[0]) => {
      const links = actual.createLinkPress(deps)
      const attach = links.attach
      links.attach = (el) => {
        if (linksAttachLast) queueMicrotask(() => attach(el))
        else attach(el)
      }
      return links
    },
  }
})
// dux would let every hint show; the page's own once-per-load latch is what these tests watch.
vi.mock("@/lib/hintsApi", () => ({ hintsApi: { claim: async () => true } }))
const notifyInfoMock = vi.fn()
vi.mock("@/lib/notify", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/notify")>()
  return { ...actual, notifyInfo: (...args: unknown[]) => notifyInfoMock(...args) }
})
vi.mock("sonner", () => ({
  toast: Object.assign(vi.fn(), { success: vi.fn(), error: vi.fn() }),
}))
vi.mock("@/components/MacroPopover", () => ({ MacroPopover: () => null }))
vi.mock("@/lib/ptySocket", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/ptySocket")>()
  return { ...actual, PtySocket: FakePtySocket }
})

let mockState: DuxState
vi.mock("@/lib/store", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/store")>()
  // The compose draft genuinely lives in the store now (keyed by target id, so
  // it survives the pane remount `reconnect()` performs), so the fake state must
  // carry the REAL slice or nothing typed into the box would ever come back.
  // Calling the real hook here also subscribes, so a draft write re-renders.
  return {
    ...actual,
    useDux: () => ({ ...mockState, composeDrafts: actual.useDux().composeDrafts }),
  }
})

installTerminalStubs()
const { TerminalPane } = await import("./TerminalPane")
// The compose drafts live in the real store, which is module state outliving one
// test, so each test starts from a clean map. Imported here rather than at the
// top of the file because the store touches `localStorage` at import time and
// `installTerminalStubs()` has to run first.
const { setComposeDraft: setComposeDraftReal } = await import("@/lib/store")
const resetComposeDrafts = () => {
  for (const id of ["s1", "t1", "tab-2", "term-1"]) setComposeDraftReal(id, "")
}

function makeState(hyperlinks: boolean, dragSelects = true): DuxState {
  return {
    conn: "open" as ConnState,
    spine: {
      projects: [],
      sessions: [
        {
          id: "s1",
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
          terminals: [],
          tabs: [
            {
              id: "s1",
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
    },
    bootstrap: {
      title: "dux",
      dux_version: "v1",
      show_changes_pane: false,
      always_show_tab_strip: false,
      available_providers: ["claude"],
      agent_tabs_max: 20,
      hyperlinks,
      drag_selects_text: dragSelects,
    },
    offline: false,
    terminalEpoch: 0,
  } as unknown as DuxState
}

// jsdom reports every box as 0x0, which makes xterm's char measurement invalid
// and its mouse-to-cell conversion bail out (so no link would ever resolve).
// Force a plausible 8x17 glyph and an 800x408 viewport so a click at (5, 5)
// lands on row 1, column 1, the first cell of the link written below.
function forceLayout() {
  Object.defineProperty(HTMLElement.prototype, "offsetWidth", {
    configurable: true,
    get(this: HTMLElement) {
      return this.classList?.contains("xterm-char-measure-element") ? 32 * 8 : 800
    },
  })
  Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
    configurable: true,
    get(this: HTMLElement) {
      return this.classList?.contains("xterm-char-measure-element") ? 17 : 408
    },
  })
  // The overview-ruler decoration canvas is created during `term.open`, and
  // xterm throws if its 2d context is null (jsdom ships no canvas backend).
  HTMLCanvasElement.prototype.getContext = (() =>
    ({
      canvas: {},
      clearRect() {},
      fillRect() {},
      save() {},
      restore() {},
      scale() {},
      measureText: () => ({ width: 8 }),
      set fillStyle(_v: unknown) {},
    }) as unknown as CanvasRenderingContext2D) as typeof HTMLCanvasElement.prototype.getContext
  Element.prototype.getBoundingClientRect = function () {
    return {
      x: 0,
      y: 0,
      top: 0,
      left: 0,
      right: 800,
      bottom: 408,
      width: 800,
      height: 408,
    } as DOMRect
  }
}

const LINK_URL = "https://example.com"
const osc8 = (url: string) => `\x1b]8;;${url}\x07link\x1b]8;;\x07`
// VT200 mouse tracking plus SGR encoding: what every measured agent CLI asks
// for (see the table in `lib/termmouse.ts`).
const MOUSE_TRACKING_ON = "\x1b[?1000h\x1b[?1006h"

let openSpy: ReturnType<typeof vi.fn>

beforeEach(() => {
  resetComposeDrafts()
  FakePtySocket.instances = []
  FakePtySocket.autoHandshake = true
  terminals.length = 0
  mockState = makeState(true)
  installTerminalStubs()
  forceLayout()
  openSpy = vi.fn()
  notifyInfoMock.mockReset()
  vi.stubGlobal("open", openSpy)
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

async function mountWithLink(): Promise<HTMLElement> {
  return (await mountLinkPane({ mouseTracking: false })).screen
}

/**
 * The same mount, plus the two things the suppression tests need: the option to
 * turn the child's mouse tracking on, and the socket whose `sendInput` IS the
 * byte stream the app would have received (the pane is the input owner in these
 * tests, so xterm's `onData`/`onBinary` both land there).
 */
async function mountLinkPane({
  mouseTracking,
  url = LINK_URL,
  after = "",
}: {
  mouseTracking: boolean
  url?: string
  // Written after the link, e.g. a second row of text or a mode change.
  after?: string
}): Promise<{
  screen: HTMLElement
  sock: FakePtySocket
  term: XTerm
  rerender: () => Promise<void>
}> {
  const { container, rerender } = render(
    <TerminalPane kind="agent" id="s1" sessionId="s1" />,
  )
  const sock = FakePtySocket.instances.at(-1)
  if (!sock) throw new Error("no PtySocket constructed")
  await act(async () => {
    sock.bytesCb?.(
      new TextEncoder().encode((mouseTracking ? MOUSE_TRACKING_ON : "") + osc8(url) + after),
    )
    await new Promise((r) => setTimeout(r, 20))
  })
  const screenEl = container.querySelector(".xterm-screen")
  if (!screenEl) throw new Error("xterm did not render a screen element")
  // Everything written before this point is setup, not a mouse report.
  sock.sendInput.mockClear()
  const term = terminals.at(-1)
  if (!term) throw new Error("no Terminal constructed")
  return {
    screen: screenEl as HTMLElement,
    sock,
    term,
    // Re-renders against whatever `mockState` now says, which is how a test
    // flips a preference on a pane that is already mounted.
    rerender: async () => {
      await act(async () => {
        rerender(<TerminalPane kind="agent" id="s1" sessionId="s1" />)
      })
    },
  }
}

function sentBytes(sock: FakePtySocket): string {
  return sock.sendInput.mock.calls
    .map(([b]) => String.fromCharCode(...(b as Uint8Array)))
    .join("")
}

async function pressReleaseNoMove(
  el: HTMLElement,
  clientX: number,
  clientY: number,
): Promise<void> {
  const opts = { bubbles: true, clientX, clientY, detail: 1, button: 0 }
  await act(async () => {
    el.dispatchEvent(new MouseEvent("mousedown", opts))
    el.dispatchEvent(new MouseEvent("mouseup", opts))
  })
}

async function clickAt(
  el: HTMLElement,
  clientX: number,
  clientY: number,
  over: {
    detail?: number
    button?: number
    ctrlKey?: boolean
    metaKey?: boolean
    shiftKey?: boolean
  } = {},
): Promise<void> {
  const opts = { bubbles: true, clientX, clientY, detail: 1, button: 0, ...over }
  await act(async () => {
    el.dispatchEvent(new MouseEvent("mousemove", { ...opts, detail: 0, button: 0 }))
    el.dispatchEvent(new MouseEvent("mousedown", opts))
    el.dispatchEvent(new MouseEvent("mouseup", opts))
  })
}

// The first cell of the link written on row 1, and a point far away from it on
// row 6 (an 8x17 glyph in an 800x408 viewport; see `forceLayout`).
// SGR mouse reports for the left button: press ends in `M`, release in `m`.
// `no-control-regex` is disabled deliberately: an ESC is precisely the byte
// under test here, and matching it is the point of the assertion.
/* eslint-disable no-control-regex */
const SGR_PRESS = new RegExp("\\x1b\\[<0;\\d+;\\d+M")
const SGR_RELEASE = new RegExp("\\x1b\\[<0;\\d+;\\d+m")
const SGR_ANY = new RegExp("\\x1b\\[<\\d+;\\d+;\\d+M")
/* eslint-enable no-control-regex */

// The SGR reports in `bytes` that break a press's pairing: a move with a button
// held, or a release, for a button the program was not sent a press for, and a
// press the program was never sent the release of.
function unpairedReports(bytes: string): string[] {
  const down = new Set<number>()
  const wrong: string[] = []
  // eslint-disable-next-line no-control-regex
  for (const [report, code, end] of bytes.matchAll(/\x1b\[<(\d+);\d+;\d+([Mm])/g)) {
    const bits = Number(code)
    if (bits & 64) continue
    const button = bits & 3
    if (end === "m") {
      if (!down.delete(button)) wrong.push(report)
    } else if (bits & 32) {
      if (button !== 3 && !down.has(button)) wrong.push(report)
    } else {
      down.add(button)
    }
  }
  return [...wrong, ...[...down].map((button) => `button ${button} pressed and never released`)]
}

const ON_LINK: [number, number] = [5, 5]
const OFF_LINK: [number, number] = [300, 100]

// One press/release pair over the link's first cell. `detail` is the browser's
// click counter (2 on the second click of a double-click); `button` is 0 for the
// primary button, 1 middle, 2 right.
async function clickLink(
  el: HTMLElement,
  { detail = 1, button = 0 }: { detail?: number; button?: number } = {},
): Promise<void> {
  const opts = { bubbles: true, clientX: 5, clientY: 5, detail, button }
  await act(async () => {
    el.dispatchEvent(new MouseEvent("mousemove", { ...opts, detail: 0, button: 0 }))
    el.dispatchEvent(new MouseEvent("mousedown", opts))
    el.dispatchEvent(new MouseEvent("mouseup", opts))
  })
}

describe("TerminalPane OSC 8 hyperlinks", () => {
  it("opens exactly one tab for a single primary click", async () => {
    const el = await mountWithLink()
    await clickLink(el)
    expect(openSpy.mock.calls).toEqual([[LINK_URL, "_blank", "noopener,noreferrer"]])
  })

  // Double-clicking is how you select a word in a terminal, and xterm's
  // Linkifier activates the link on EVERY mouseup, so the second click of that
  // gesture would open a second tab.
  it("opens only one tab for a double-click, which selects a word", async () => {
    const el = await mountWithLink()
    await clickLink(el, { detail: 1 })
    await clickLink(el, { detail: 2 })
    expect(openSpy).toHaveBeenCalledTimes(1)
  })

  it("opens only one tab for a triple-click, which selects a line", async () => {
    const el = await mountWithLink()
    await clickLink(el, { detail: 1 })
    await clickLink(el, { detail: 2 })
    await clickLink(el, { detail: 3 })
    expect(openSpy).toHaveBeenCalledTimes(1)
  })

  // xterm's Linkifier does not look at `button`, so a right-click over a link
  // activated it as well, and in dux a right-click is the PASTE gesture, so the
  // user got a paste AND a new tab they never asked for.
  it("does not open on a right-click, which is the paste gesture", async () => {
    const el = await mountWithLink()
    await clickLink(el, { button: 2 })
    expect(openSpy).not.toHaveBeenCalled()
  })

  it("does not open on a middle-click", async () => {
    const el = await mountWithLink()
    await clickLink(el, { button: 1 })
    expect(openSpy).not.toHaveBeenCalled()
  })

  it("does not open when the hyperlinks preference is off", async () => {
    mockState = makeState(false)
    const el = await mountWithLink()
    await clickLink(el)
    expect(openSpy).not.toHaveBeenCalled()
  })

  // With mouse tracking OFF nothing is suppressed, so the click must reach
  // xterm's own machinery exactly as it always did.
  it("sends no mouse report for a link click when the app is not tracking", async () => {
    const { screen, sock } = await mountLinkPane({ mouseTracking: false })
    await clickAt(screen, ...ON_LINK)
    expect(openSpy).toHaveBeenCalledTimes(1)
    expect(sentBytes(sock)).toBe("")
  })
})

/**
 * The click that dispatches a link never reaches a mouse-tracking app.
 *
 * The bug: with tracking on, dux's browser-side `window.open` AND the forwarded
 * mouse report both fired, and the agent CLI answers the report by opening the
 * URL on the SERVER's machine. Two tabs, one of them on the wrong computer.
 *
 * ORDER MATTERS in this file. The positive control comes first: without it a
 * "zero bytes were sent" assertion would pass just as happily against a broken
 * harness that never sends bytes at all.
 */
describe("a link click under a mouse-tracking app", () => {
  it("POSITIVE CONTROL: an ordinary click off the link is still reported", async () => {
    const { screen, sock } = await mountLinkPane({ mouseTracking: true })
    await clickAt(screen, ...OFF_LINK)
    expect(sentBytes(sock)).toMatch(SGR_PRESS)
    expect(sentBytes(sock)).toMatch(SGR_RELEASE)
    expect(openSpy).not.toHaveBeenCalled()
  })

  // The hint says "dux opened that link in your browser", so it must not fire
  // for a press dux swallowed and then opened NOTHING from. This test has to
  // come before the hint test below: the latch is module scope, so the first
  // raise in this file is the only one.
  it("stays quiet when a suppressed click opens nothing", async () => {
    // The preference turned off under a link ALREADY on screen: xterm keeps the
    // link (the parser gate only affects cells written after the flip), so the
    // press is still swallowed, and dux opens nothing.
    const { screen, sock, rerender } = await mountLinkPane({ mouseTracking: true })
    mockState = makeState(false)
    await rerender()
    await clickAt(screen, ...ON_LINK)
    // Still swallowed: forwarding it would hand the app the click and bring the
    // server-side open back.
    expect(sentBytes(sock)).toBe("")
    expect(openSpy).not.toHaveBeenCalled()
    expect(notifyInfoMock).not.toHaveBeenCalled()
  })

  // The hint tells the visitor the hatch exists, the first time dux takes a
  // click away from the app, and never again in this page session. The latch is
  // module scope, so this has to be the FIRST suppressing test in the file and
  // every test after it asserts the silence (see the one below it).
  it("names the hatch chord on the first suppressed click", async () => {
    const { screen } = await mountLinkPane({ mouseTracking: true })
    await clickAt(screen, ...ON_LINK)
    await clickAt(screen, ...ON_LINK)
    expect(notifyInfoMock).toHaveBeenCalledTimes(1)
    expect(String(notifyInfoMock.mock.calls[0][0])).toMatch(/Ctrl/)
  })

  it("opens exactly one tab and reports nothing to the app", async () => {
    const { screen, sock } = await mountLinkPane({ mouseTracking: true })
    await clickAt(screen, ...ON_LINK)
    expect(openSpy.mock.calls).toEqual([[LINK_URL, "_blank", "noopener,noreferrer"]])
    expect(sentBytes(sock)).toBe("")
    // ...and the hint stays retired for the rest of the session.
    expect(notifyInfoMock).not.toHaveBeenCalled()
  })

  // The second press of a double-click is still swallowed even though it opens
  // nothing: forwarding it would hand the app a clean click and resurrect the
  // server-side open, once per extra click of a select-a-word gesture.
  it("leaks neither a second tab nor a report on a double-click", async () => {
    const { screen, sock } = await mountLinkPane({ mouseTracking: true })
    await clickAt(screen, ...ON_LINK, { detail: 1 })
    await clickAt(screen, ...ON_LINK, { detail: 2 })
    expect(openSpy).toHaveBeenCalledTimes(1)
    expect(sentBytes(sock)).toBe("")
  })

  // The escape hatch: Ctrl (Cmd on a Mac) hands the click to the app instead,
  // and dux opens nothing, or the hatch would be a double-open of its own.
  it("forwards a hatch-chord click to the app and opens nothing", async () => {
    const { screen, sock } = await mountLinkPane({ mouseTracking: true })
    await clickAt(screen, ...ON_LINK, { ctrlKey: true })
    expect(sentBytes(sock)).toMatch(SGR_ANY)
    expect(openSpy).not.toHaveBeenCalled()
  })

  // A press swallowed on a link and released somewhere else must emit NOTHING:
  // a release-without-press report is a gesture the app never saw begin. And
  // the next click must still work, so the in-flight state cannot wedge.
  it("emits no report for a press that slides off the link, and does not wedge", async () => {
    const { screen, sock } = await mountLinkPane({ mouseTracking: true })
    await act(async () => {
      screen.dispatchEvent(
        new MouseEvent("mousemove", { bubbles: true, clientX: 5, clientY: 5 }),
      )
      screen.dispatchEvent(
        new MouseEvent("mousedown", {
          bubbles: true,
          clientX: 5,
          clientY: 5,
          button: 0,
          detail: 1,
        }),
      )
      screen.dispatchEvent(
        new MouseEvent("mouseup", {
          bubbles: true,
          clientX: 300,
          clientY: 100,
          button: 0,
          detail: 1,
        }),
      )
    })
    expect(sentBytes(sock)).toBe("")
    expect(openSpy).not.toHaveBeenCalled()
    // Not wedged: the next ordinary click reports as usual.
    await clickAt(screen, ...OFF_LINK)
    expect(sentBytes(sock)).toMatch(SGR_PRESS)
  })

  // The one-shot document listener that clears an outside release OBSERVES; it
  // must never stop propagation, or a stale arming (a release that happened
  // off-window, so no mouseup ever arrived) would eat an unrelated one later.
  it("never swallows an unrelated mouseup after a release off-window", async () => {
    const { screen, sock } = await mountLinkPane({ mouseTracking: true })
    await act(async () => {
      screen.dispatchEvent(
        new MouseEvent("mousemove", { bubbles: true, clientX: 5, clientY: 5 }),
      )
      screen.dispatchEvent(
        new MouseEvent("mousedown", {
          bubbles: true,
          clientX: 5,
          clientY: 5,
          button: 0,
          detail: 1,
        }),
      )
    })
    // ...the visitor releases outside the browser window, so no mouseup is
    // delivered for that press at all. Some later, unrelated mouseup elsewhere
    // on the page must reach its own listeners untouched.
    let seen = 0
    const spy = () => {
      seen++
    }
    document.addEventListener("mouseup", spy)
    await act(async () => {
      document.body.dispatchEvent(new MouseEvent("mouseup", { bubbles: true }))
    })
    document.removeEventListener("mouseup", spy)
    expect(seen).toBe(1)
    expect(openSpy).not.toHaveBeenCalled()
    expect(sentBytes(sock)).toBe("")
  })

  // The two halves of "the hover record must be TRUE at the moment of the
  // press", which is what the press-time prime buys. Both use a press with NO
  // mousemove of its own, the case passive hover tracking cannot answer: the
  // pointer can end up somewhere new without a move event dux saw (the buffer
  // scrolls under a still pointer, a resize clears the current link, or the
  // click is simply the first thing that happens on the page).
  //
  // A stale TRUE is the dangerous direction: it swallows an ordinary click,
  // which in a TUI is a button press.
  it("does not swallow an unhovered click off the link after hovering it", async () => {
    const { screen, sock } = await mountLinkPane({ mouseTracking: true })
    await act(async () => {
      screen.dispatchEvent(
        new MouseEvent("mousemove", { bubbles: true, clientX: 5, clientY: 5 }),
      )
    })
    await pressReleaseNoMove(screen, ...OFF_LINK)
    expect(sentBytes(sock)).toMatch(SGR_PRESS)
    expect(sentBytes(sock)).toMatch(SGR_RELEASE)
    expect(openSpy).not.toHaveBeenCalled()
  })

  // ...and a stale FALSE leaks the server-side open the whole change is about.
  it("suppresses a press on a link that no mousemove ever hovered", async () => {
    const { screen, sock } = await mountLinkPane({ mouseTracking: true })
    await pressReleaseNoMove(screen, ...ON_LINK)
    expect(openSpy).toHaveBeenCalledTimes(1)
    expect(sentBytes(sock)).toBe("")
  })

  // THE FORCE-LOCAL-SELECTION GESTURE STAYS A SELECTION. Shift (Option on a
  // Mac) is the documented way to select and copy text out of a mouse-tracking
  // app, and a URL is exactly the text people select. xterm's own `mousedown`
  // returns before it sends anything under that modifier, so letting the press
  // through forwards nothing AND lets xterm start the selection; dux must open
  // no tab out of it either.
  it("selects the link locally under the force-selection modifier", async () => {
    mockState = makeState(true, false)
    const { screen, sock, term } = await mountLinkPane({ mouseTracking: true })
    const at = (type: string, x: number, over: Record<string, unknown> = {}) =>
      new MouseEvent(type, {
        bubbles: true,
        clientX: x,
        clientY: 5,
        button: 0,
        detail: 1,
        shiftKey: true,
        ...over,
      })
    await act(async () => {
      screen.dispatchEvent(at("mousemove", 1, { detail: 0 }))
      screen.dispatchEvent(at("mousedown", 1))
      screen.dispatchEvent(at("mousemove", 45, { detail: 0, buttons: 1 }))
      screen.dispatchEvent(at("mouseup", 45))
    })
    expect(term.getSelection()).toBe("link")
    expect(openSpy).not.toHaveBeenCalled()
    expect(sentBytes(sock)).toBe("")
    // CONTROL, so none of the three above can pass for want of a link under the
    // press: the SAME point without the modifier is the swallowed link click.
    await clickAt(screen, 1, 5)
    expect(openSpy.mock.calls).toEqual([[LINK_URL, "_blank", "noopener,noreferrer"]])
    expect(sentBytes(sock)).toBe("")
  })

  // A right press MID-GESTURE (the visitor chords a paste while the left button
  // is still down on a swallowed link press) must not wipe the in-flight record:
  // the left release would then be forwarded on its own, and a release with no
  // press is a report for a gesture the app never saw begin.
  it("keeps a swallowed press paired when a right press chords into it", async () => {
    // With the setting on a press of another button during a held one is kept
    // from the program; see the plain-drag tests below.
    mockState = makeState(true, false)
    const { screen, sock } = await mountLinkPane({ mouseTracking: true })
    const at = (type: string, over: Record<string, unknown> = {}) =>
      new MouseEvent(type, {
        bubbles: true,
        clientX: 5,
        clientY: 5,
        button: 0,
        detail: 1,
        ...over,
      })
    await act(async () => {
      screen.dispatchEvent(at("mousemove", { detail: 0 }))
      screen.dispatchEvent(at("mousedown"))
      screen.dispatchEvent(at("mousedown", { button: 2, buttons: 3 }))
      screen.dispatchEvent(at("mouseup", { button: 2, buttons: 1 }))
      screen.dispatchEvent(at("mouseup"))
    })
    // The right button is untouched and reaches the app (the positive control
    // for this test: the bytes below are missing, not absent for want of a
    // working harness).
    /* eslint-disable-next-line no-control-regex */
    expect(sentBytes(sock)).toMatch(new RegExp("\\x1b\\[<2;\\d+;\\d+M"))
    // ...and the left pair stayed swallowed, both halves.
    expect(sentBytes(sock)).not.toMatch(SGR_PRESS)
    expect(sentBytes(sock)).not.toMatch(SGR_RELEASE)
    // Not wedged either: the next ordinary click reports as usual.
    sock.sendInput.mockClear()
    await clickAt(screen, ...OFF_LINK)
    expect(sentBytes(sock)).toMatch(SGR_PRESS)
  })

  // dux's own replays travel the capture phase too (a `bubbles: false` event
  // still runs capture listeners on its ancestors), so the intercept has to let
  // them past or the touch link probe would probe nothing.
  it("lets dux's own tagged link probe through", async () => {
    const { screen, sock } = await mountLinkPane({ mouseTracking: true })
    let activations = 0
    const opened = () => {
      activations = openSpy.mock.calls.length
      return activations
    }
    const hit = activateLinkAtPoint(screen, 5, 5, opened)
    expect(hit).toBe(true)
    expect(openSpy).toHaveBeenCalledTimes(1)
    // ...and the probe itself reports nothing to the app either, because it is
    // dispatched at the screen element and does not bubble.
    expect(sentBytes(sock)).toBe("")
  })
})

// What a plain drag does while the program in the pane tracks the mouse, with
// `ui.drag_selects_text` on (the default) and off. The second row reads "hello
// world" from its first cell; in an 8x17 glyph a point at x = 8c + 1 is in
// column c, and y = 25 is on that row.
describe("a plain drag under a mouse-tracking app", () => {
  const ROW_TWO = "\r\nhello world"
  const Y = 25
  const ev = (type: string, x: number, y: number, over: Record<string, unknown> = {}) =>
    new MouseEvent(type, {
      bubbles: true,
      cancelable: true,
      clientX: x,
      clientY: y,
      button: 0,
      buttons: type === "mouseup" ? 0 : 1,
      detail: type === "mousemove" ? 0 : 1,
      ...over,
    })
  const send = async (el: EventTarget, ...events: MouseEvent[]) => {
    await act(async () => {
      for (const e of events) el.dispatchEvent(e)
    })
  }
  // "hello", pressed in its first cell and released in the space after it.
  const dragHello = (screen: HTMLElement, over: Record<string, unknown> = {}) =>
    send(
      screen,
      ev("mousemove", 1, Y, { buttons: 0, ...over }),
      ev("mousedown", 1, Y, over),
      ev("mousemove", 20, Y, over),
      ev("mousemove", 41, Y, over),
      ev("mouseup", 41, Y, over),
    )

  it("selects exactly the dragged characters and sends the program nothing", async () => {
    const { screen, sock, term } = await mountLinkPane({ mouseTracking: true, after: ROW_TWO })
    await send(screen, ev("mousedown", 1, Y), ev("mousemove", 41, Y))
    expect(term.getSelection()).toBe("hello")
    await send(screen, ev("mouseup", 41, Y))
    expect(term.getSelection()).toBe("hello")
    expect(sentBytes(sock)).toBe("")
    expect(openSpy).not.toHaveBeenCalled()
  })

  // Pressed at column 38 (1-based) and let go 3px on, in column 39: a click,
  // which the program gets whole when the button comes up, at the pressed cell.
  it("sends a click to the program when the button is released, at the pressed cell", async () => {
    const { screen, sock, term } = await mountLinkPane({ mouseTracking: true, after: ROW_TWO })
    await send(screen, ev("mousedown", 302, 100), ev("mousemove", 305, 100))
    expect(sentBytes(sock)).toBe("")
    await send(screen, ev("mouseup", 305, 100))
    expect(sentBytes(sock)).toBe("\x1b[<0;38;6M\x1b[<0;38;6m")
    expect(term.getSelection()).toBe("")
  })

  it("sends both clicks of a double-click", async () => {
    const { screen, sock } = await mountLinkPane({ mouseTracking: true, after: ROW_TWO })
    await send(
      screen,
      ev("mousedown", 302, 100),
      ev("mouseup", 302, 100),
      ev("mousedown", 302, 100, { detail: 2 }),
      ev("mouseup", 302, 100, { detail: 2 }),
    )
    expect(sentBytes(sock)).toBe("\x1b[<0;38;6M\x1b[<0;38;6m".repeat(2))
  })

  // The program asks for the default encoding here, whose reports xterm sends
  // without counting them as typing, so xterm itself would keep the selection.
  it("drops dux's selection when a click goes to the program", async () => {
    const { screen, sock, term } = await mountLinkPane({
      mouseTracking: true,
      after: `${ROW_TWO}\x1b[?1006l`,
    })
    await dragHello(screen)
    expect(term.getSelection()).toBe("hello")
    await send(screen, ev("mousedown", 302, 100), ev("mouseup", 302, 100))
    expect(sentBytes(sock)).not.toBe("")
    expect(term.getSelection()).toBe("")
  })

  // Shift off a Mac: the press goes at once and the motion and release follow,
  // each without the modifier, as a plain drag reaches the program with the
  // setting off. The program asks for motion while a button is held (1002).
  it("sends the whole drag to the program at once under the force-selection modifier", async () => {
    const { screen, sock, term } = await mountLinkPane({
      mouseTracking: true,
      after: `${ROW_TWO}\x1b[?1002h`,
    })
    const shift = { shiftKey: true }
    await send(screen, ev("mousedown", 1, Y, shift))
    expect(sentBytes(sock)).toBe("\x1b[<0;1;2M")
    await send(screen, ev("mousemove", 41, Y, shift), ev("mouseup", 41, Y, shift))
    expect(sentBytes(sock)).toBe("\x1b[<0;1;2M\x1b[<32;6;2M\x1b[<0;6;2m")
    expect(term.getSelection()).toBe("")
  })

  it("leaves the other buttons to the program, sent at once", async () => {
    const { screen, sock } = await mountLinkPane({ mouseTracking: true, after: ROW_TWO })
    await send(screen, ev("mousedown", 302, 100, { button: 2, buttons: 2 }))
    expect(sentBytes(sock)).toBe("\x1b[<2;38;6M")
    await send(screen, ev("mouseup", 302, 100, { button: 2 }))
  })

  // The left button's release reaches xterm as dux's replay; xterm takes a
  // release with no button left down as the end of every press it reported.
  it("keeps another button held through a click, so its release still reaches the program", async () => {
    const { screen, sock } = await mountLinkPane({ mouseTracking: true, after: ROW_TWO })
    await send(
      screen,
      ev("mousedown", 302, 100, { button: 1, buttons: 4 }),
      ev("mousedown", 302, 100, { buttons: 5 }),
      ev("mouseup", 302, 100, { buttons: 4 }),
      ev("mouseup", 302, 100, { button: 1, buttons: 0 }),
    )
    expect(sentBytes(sock)).toBe(
      "\x1b[<1;38;6M\x1b[<0;38;6M\x1b[<0;38;6m\x1b[<1;38;6m",
    )
  })

  // The default encoding again: xterm clears nothing for a report there, so
  // dux does, for whatever reaches the program and not only a main-button click.
  it("drops dux's selection when another button's report goes to the program", async () => {
    const { screen, sock, term } = await mountLinkPane({
      mouseTracking: true,
      after: `${ROW_TWO}\x1b[?1006l`,
    })
    await dragHello(screen)
    expect(term.getSelection()).toBe("hello")
    await send(
      screen,
      ev("mousedown", 302, 100, { button: 2, buttons: 2 }),
      ev("mouseup", 302, 100, { button: 2 }),
    )
    expect(sentBytes(sock)).toContain("\x1b[M")
    expect(term.getSelection()).toBe("")
  })

  // A press dux held sent the program nothing, so losing it sends nothing; a
  // drag handed to the program gets its release, so no button stays down.
  it("ends a press cleanly when the window loses the pointer", async () => {
    const { screen, sock } = await mountLinkPane({ mouseTracking: true, after: ROW_TWO })
    await send(screen, ev("mousedown", 302, 100))
    await act(async () => {
      window.dispatchEvent(new Event("blur"))
    })
    expect(sentBytes(sock)).toBe("")
    await send(screen, ev("mousedown", 1, Y, { shiftKey: true }))
    await act(async () => {
      window.dispatchEvent(new Event("blur"))
    })
    expect(sentBytes(sock)).toBe("\x1b[<0;1;2M\x1b[<0;1;2m")
    // Nothing is left armed: the next click is an ordinary one.
    sock.sendInput.mockClear()
    await send(screen, ev("mousedown", 302, 100), ev("mouseup", 302, 100))
    expect(sentBytes(sock)).toBe("\x1b[<0;38;6M\x1b[<0;38;6m")
  })

  it("selects a drag that starts on a link and opens nothing", async () => {
    const { screen, sock, term } = await mountLinkPane({ mouseTracking: true })
    await send(
      screen,
      ev("mousemove", 1, 5, { buttons: 0 }),
      ev("mousedown", 1, 5),
      ev("mousemove", 33, 5),
      ev("mouseup", 33, 5),
    )
    expect(term.getSelection()).toBe("link")
    expect(openSpy).not.toHaveBeenCalled()
    expect(sentBytes(sock)).toBe("")
  })

  // xterm's own link handling remembers the link under the last press it saw;
  // dux keeps the presses of these drags from it, so that memory is stale.
  it.each([
    ["a right click", { button: 2, buttons: 2 }],
    ["a middle click", { button: 1, buttons: 4 }],
  ])("opens nothing for a drag inside a link after %s on it", async (_name, button) => {
    const { screen, sock, term } = await mountLinkPane({ mouseTracking: true })
    await send(
      screen,
      ev("mousemove", 1, 5, { buttons: 0 }),
      ev("mousedown", 1, 5, button),
      ev("mouseup", 1, 5, { ...button, buttons: 0 }),
    )
    expect(sentBytes(sock)).not.toBe("")
    sock.sendInput.mockClear()
    await send(screen, ev("mousedown", 1, 5), ev("mousemove", 25, 5), ev("mouseup", 25, 5))
    expect(term.getSelection()).not.toBe("")
    expect(openSpy).not.toHaveBeenCalled()
    expect(sentBytes(sock)).toBe("")
  })

  it("opens nothing for a drag inside a link clicked before the program took the mouse", async () => {
    const { screen, sock, term } = await mountLinkPane({ mouseTracking: false })
    await clickAt(screen, ...ON_LINK)
    expect(openSpy).toHaveBeenCalledTimes(1)
    await act(async () => {
      sock.bytesCb?.(new TextEncoder().encode(MOUSE_TRACKING_ON))
      await new Promise((r) => setTimeout(r, 20))
    })
    await send(screen, ev("mousedown", 1, 5), ev("mousemove", 25, 5), ev("mouseup", 25, 5))
    expect(term.getSelection()).not.toBe("")
    expect(openSpy).toHaveBeenCalledTimes(1)
    expect(sentBytes(sock)).toBe("")
  })

  // The modifier gives a drag to the program wherever it starts; a click on a
  // link stays the link's, so the press waits until the pointer moves.
  it("sends a drag that starts on a link under the force-selection modifier to the program", async () => {
    const { screen, sock, term } = await mountLinkPane({
      mouseTracking: true,
      after: "\x1b[?1002h",
    })
    const shift = { shiftKey: true }
    await send(
      screen,
      ev("mousemove", 1, 5, { buttons: 0, ...shift }),
      ev("mousedown", 1, 5, shift),
      ev("mousemove", 25, 5, shift),
      ev("mouseup", 25, 5, shift),
    )
    expect(sentBytes(sock)).toBe("\x1b[<0;1;1M\x1b[<32;4;1M\x1b[<0;4;1m")
    expect(openSpy).not.toHaveBeenCalled()
    expect(term.getSelection()).toBe("")
  })

  // On a tablet that reports itself as an iPad, xterm forces its selection with
  // Shift as on any other machine that is not a Mac, though dux's own modifier
  // there is Option.
  it("selects a plain drag on a device that reports itself as an iPad", async () => {
    const platform = vi.spyOn(navigator, "platform", "get").mockReturnValue("iPad")
    try {
      const { screen, sock, term } = await mountLinkPane({ mouseTracking: true, after: ROW_TWO })
      await dragHello(screen)
      expect(term.getSelection()).toBe("hello")
      expect(sentBytes(sock)).toBe("")
    } finally {
      platform.mockRestore()
    }
  })

  // The pane attaches the link handling first; here its listeners go on after
  // the drag selection's, and a click and a drag on a link come out the same.
  it("handles a link the same when the link handling is attached last", async () => {
    linksAttachLast = true
    try {
      const { screen, sock, term } = await mountLinkPane({ mouseTracking: true })
      await clickAt(screen, ...ON_LINK)
      expect(openSpy).toHaveBeenCalledTimes(1)
      expect(sentBytes(sock)).toBe("")
      await send(screen, ev("mousedown", 1, 5), ev("mousemove", 33, 5), ev("mouseup", 33, 5))
      expect(term.getSelection()).toBe("link")
      expect(openSpy).toHaveBeenCalledTimes(1)
      expect(sentBytes(sock)).toBe("")
    } finally {
      linksAttachLast = false
    }
  })

  it("opens a link clicked under the force-selection modifier and sends nothing", async () => {
    const { screen, sock } = await mountLinkPane({ mouseTracking: true })
    await clickAt(screen, ...ON_LINK, { shiftKey: true })
    expect(openSpy.mock.calls).toEqual([[LINK_URL, "_blank", "noopener,noreferrer"]])
    expect(sentBytes(sock)).toBe("")
  })

  it("sends a plain drag to the program at once when the setting is off", async () => {
    mockState = makeState(true, false)
    const { screen, sock, term } = await mountLinkPane({ mouseTracking: true, after: ROW_TWO })
    await send(screen, ev("mousedown", 1, Y))
    expect(sentBytes(sock)).toBe("\x1b[<0;1;2M")
    await send(screen, ev("mousemove", 41, Y), ev("mouseup", 41, Y))
    expect(term.getSelection()).toBe("")
  })

  it("follows the setting on a pane that is already open", async () => {
    const { screen, sock, rerender } = await mountLinkPane({ mouseTracking: true, after: ROW_TWO })
    mockState = makeState(true, false)
    await rerender()
    await send(screen, ev("mousedown", 302, 100))
    expect(sentBytes(sock)).toBe("\x1b[<0;38;6M")
    await send(screen, ev("mouseup", 302, 100))
  })

  // Whichever button goes down first decides: one the program was sent keeps
  // every later press with the program, and one dux holds keeps every other
  // button from it until all are up. The program asks for moves with a button
  // held (1002), and 302 to 305 crosses from column 38 into 39.
  const MOVES = `${ROW_TWO}\x1b[?1002h`
  it.each([
    ["a click", 305],
    ["a drag", 360],
  ])("leaves %s made while another button is down to the program", async (_name, endX) => {
    const { screen, sock, term } = await mountLinkPane({ mouseTracking: true, after: MOVES })
    await send(
      screen,
      ev("mousedown", 302, 100, { button: 1, buttons: 4 }),
      ev("mousedown", 302, 100, { buttons: 5 }),
      ev("mousemove", endX, 100, { buttons: 5 }),
      ev("mouseup", endX, 100, { buttons: 4 }),
      ev("mouseup", endX, 100, { button: 1, buttons: 0 }),
    )
    expect(sentBytes(sock)).toMatch(SGR_PRESS)
    expect(unpairedReports(sentBytes(sock))).toEqual([])
    expect(term.getSelection()).toBe("")
  })

  const right = { button: 2 }
  it.each([
    [
      "a click",
      () => [
        ev("mousedown", 302, 100),
        ev("mousedown", 302, 100, { ...right, buttons: 3 }),
        ev("mouseup", 302, 100, { ...right, buttons: 1 }),
        ev("mousemove", 305, 100),
        ev("mouseup", 305, 100),
      ],
      "\x1b[<0;38;6M\x1b[<0;38;6m",
    ],
    [
      "a click whose other button stays down after it",
      () => [
        ev("mousedown", 302, 100),
        ev("mousedown", 302, 100, { ...right, buttons: 3 }),
        ev("mouseup", 302, 100, { buttons: 2 }),
        ev("mousemove", 360, 100, { buttons: 2 }),
        ev("mousedown", 360, 100, { buttons: 3 }),
        ev("mouseup", 360, 100, { buttons: 2 }),
        ev("mouseup", 360, 100, { ...right, buttons: 0 }),
      ],
      "\x1b[<0;38;6M\x1b[<0;38;6m",
    ],
    [
      "a drag that moves after the other press",
      () => [
        ev("mousedown", 1, Y),
        ev("mousedown", 1, Y, { ...right, buttons: 3 }),
        ev("mousemove", 20, Y, { buttons: 3 }),
        ev("mouseup", 20, Y, { ...right, buttons: 1 }),
        ev("mousemove", 41, Y),
        ev("mouseup", 41, Y),
      ],
      "",
    ],
    [
      "a drag that is already selecting",
      () => [
        ev("mousedown", 1, Y),
        ev("mousemove", 20, Y),
        ev("mousedown", 20, Y, { ...right, buttons: 3 }),
        ev("mouseup", 20, Y, { ...right, buttons: 1 }),
        ev("mousemove", 41, Y),
        ev("mouseup", 41, Y),
      ],
      "",
    ],
  ])("keeps another button pressed during %s from the program", async (_name, events, sent) => {
    const { screen, sock, term } = await mountLinkPane({ mouseTracking: true, after: MOVES })
    await send(screen, ...events())
    expect(sentBytes(sock)).toBe(sent)
    expect(unpairedReports(sentBytes(sock))).toEqual([])
    // xterm ends its selection at any button's release, here the other one's.
    if (sent === "") expect(term.getSelection()).toBe("he")
    // Nothing is left armed: the next click is an ordinary one.
    sock.sendInput.mockClear()
    await send(screen, ev("mousedown", 302, 100), ev("mouseup", 302, 100))
    expect(sentBytes(sock)).toBe("\x1b[<0;38;6M\x1b[<0;38;6m")
  })

  // A drag under the modifier sent the program the main press; another button
  // still reaches nothing, and the main release leaves no button held.
  const shift = { shiftKey: true }
  it.each([
    [
      "with the modifier still held",
      () => [
        ev("mousedown", 1, Y, shift),
        ev("mousemove", 20, Y, shift),
        ev("mousedown", 20, Y, { ...right, ...shift, buttons: 3 }),
        ev("mouseup", 20, Y, { ...right, ...shift, buttons: 1 }),
        ev("mousemove", 41, Y, shift),
        ev("mouseup", 41, Y, shift),
      ],
    ],
    [
      "with the modifier let go",
      () => [
        ev("mousedown", 1, Y, shift),
        ev("mousemove", 20, Y),
        ev("mousedown", 20, Y, { ...right, buttons: 3 }),
        ev("mouseup", 20, Y, { ...right, buttons: 1 }),
        ev("mousemove", 41, Y),
        ev("mouseup", 41, Y),
      ],
    ],
    [
      "when the main button comes up first",
      () => [
        ev("mousedown", 1, Y, shift),
        ev("mousemove", 20, Y, shift),
        ev("mousedown", 20, Y, { ...right, ...shift, buttons: 3 }),
        ev("mouseup", 20, Y, { ...shift, buttons: 2 }),
        ev("mousemove", 41, Y, { ...shift, buttons: 2 }),
        ev("mousemove", 60, Y, { ...shift, buttons: 2 }),
        ev("mouseup", 60, Y, { ...right, ...shift, buttons: 0 }),
      ],
    ],
  ])("keeps another button from a drag sent to the program %s", async (_name, events) => {
    const { screen, sock } = await mountLinkPane({ mouseTracking: true, after: MOVES })
    await send(screen, ...events())
    expect(sentBytes(sock).startsWith("\x1b[<0;1;2M")).toBe(true)
    expect(sentBytes(sock)).toMatch(SGR_RELEASE)
    // eslint-disable-next-line no-control-regex
    expect(sentBytes(sock)).not.toMatch(/\x1b\[<(2|6|34|38);/)
    expect(unpairedReports(sentBytes(sock))).toEqual([])
    sock.sendInput.mockClear()
    await send(screen, ev("mousedown", 302, 100), ev("mouseup", 302, 100))
    expect(sentBytes(sock)).toBe("\x1b[<0;38;6M\x1b[<0;38;6m")
  })

  it("keeps another button from a drag on a link sent to the program", async () => {
    const { screen, sock } = await mountLinkPane({ mouseTracking: true, after: "\x1b[?1002h" })
    await send(
      screen,
      ev("mousemove", 1, 5, { buttons: 0, ...shift }),
      ev("mousedown", 1, 5, shift),
      ev("mousedown", 1, 5, { ...right, ...shift, buttons: 3 }),
      ev("mousemove", 25, 5, { ...shift, buttons: 3 }),
      ev("mouseup", 25, 5, { ...right, ...shift, buttons: 1 }),
      ev("mouseup", 25, 5, shift),
    )
    expect(sentBytes(sock)).toBe("\x1b[<0;1;1M\x1b[<32;4;1M\x1b[<0;4;1m")
    expect(openSpy).not.toHaveBeenCalled()
  })

  // The right button went to the program first, so the main press after it
  // does too, on a link as anywhere else.
  it("sends a main press on a link made while another button is down to the program", async () => {
    const { screen, sock } = await mountLinkPane({ mouseTracking: true, after: "\x1b[?1002h" })
    await send(
      screen,
      ev("mousemove", 1, 5, { buttons: 0 }),
      ev("mousedown", 1, 5, { ...right, buttons: 2 }),
      ev("mousedown", 1, 5, { buttons: 3 }),
      ev("mousemove", 25, 5, { buttons: 3 }),
      ev("mouseup", 25, 5, { buttons: 2 }),
      ev("mouseup", 25, 5, { ...right, buttons: 0 }),
    )
    expect(sentBytes(sock)).toBe(
      "\x1b[<2;1;1M\x1b[<0;1;1M\x1b[<32;4;1M\x1b[<0;4;1m\x1b[<2;4;1m",
    )
    expect(openSpy).not.toHaveBeenCalled()
  })

  // The main button comes up while the right one stays down, then goes down
  // again: that press is still another button's, kept from the program.
  it("keeps every button from the program until all are up after a selection", async () => {
    const { screen, sock, term } = await mountLinkPane({ mouseTracking: true, after: MOVES })
    await send(
      screen,
      ev("mousedown", 1, Y),
      ev("mousemove", 41, Y),
      ev("mousedown", 41, Y, { ...right, buttons: 3 }),
      ev("mouseup", 41, Y, { buttons: 2 }),
      ev("mousedown", 302, 100, { buttons: 3 }),
      ev("mousemove", 360, 100, { buttons: 3 }),
      ev("mouseup", 360, 100, { buttons: 2 }),
      ev("mouseup", 360, 100, { ...right, buttons: 0 }),
    )
    expect(sentBytes(sock)).toBe("")
    expect(term.getSelection()).toBe("hello")
  })

  // The default encoding, where xterm clears nothing for a report: a touch
  // selection stays through a tap's replayed click, as with the setting off.
  it("keeps a touch selection when a report goes to the program", async () => {
    const { screen, sock, term } = await mountLinkPane({
      mouseTracking: true,
      after: `${ROW_TWO}\x1b[?1006l`,
    })
    const touch = new MouseEvent("pointerdown", { bubbles: true, clientX: 302, clientY: 100 })
    Object.defineProperty(touch, "pointerType", { value: "touch" })
    await send(screen, touch)
    term.select(0, 1, 5)
    expect(term.getSelection()).toBe("hello")
    await send(
      screen,
      markDuxReplay(ev("mousedown", 302, 100)),
      markDuxReplay(ev("mouseup", 302, 100)),
    )
    expect(sentBytes(sock)).toContain("\x1b[M")
    expect(term.getSelection()).toBe("hello")
  })

  // xterm's own link handling opens a link whose press and release are both on
  // it, however far apart; a click still opens it.
  it("selects a drag inside a link and opens nothing when the program does not track the mouse", async () => {
    const { screen, sock, term } = await mountLinkPane({ mouseTracking: false })
    await send(
      screen,
      ev("mousemove", 1, 5, { buttons: 0 }),
      ev("mousedown", 1, 5),
      ev("mousemove", 25, 5),
      ev("mouseup", 25, 5),
    )
    expect(term.getSelection()).toBe("lin")
    expect(openSpy).not.toHaveBeenCalled()
    await clickAt(screen, ...ON_LINK)
    expect(openSpy).toHaveBeenCalledTimes(1)
    expect(sentBytes(sock)).toBe("")
  })

  // With the setting off a sweep that ends on the link it started on counts as
  // a click on it, and the program gets nothing.
  it("opens a link swept inside under a program tracking the mouse when the setting is off", async () => {
    mockState = makeState(true, false)
    const { screen, sock, term } = await mountLinkPane({ mouseTracking: true })
    await send(
      screen,
      ev("mousemove", 1, 5, { buttons: 0 }),
      ev("mousedown", 1, 5),
      ev("mousemove", 25, 5),
      ev("mouseup", 25, 5),
    )
    expect(openSpy).toHaveBeenCalledTimes(1)
    expect(term.getSelection()).toBe("")
    expect(sentBytes(sock)).toBe("")
  })

  it("leaves a drag to xterm's own selection when the program does not track the mouse", async () => {
    const { screen, sock, term } = await mountLinkPane({ mouseTracking: false, after: ROW_TWO })
    await dragHello(screen)
    expect(term.getSelection()).toBe("hello")
    await send(screen, ev("mousedown", 302, 100), ev("mouseup", 302, 100))
    expect(sentBytes(sock)).toBe("")
  })
})
