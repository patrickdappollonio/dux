// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import type { Terminal } from "@xterm/xterm"
import type { FitAddon } from "@xterm/addon-fit"

import { createResizeCoordinator } from "./resizeCoordinator"

// The coordinator touches exactly four things: xterm's geometry and its
// `onResize`/`write`, the fit addon, the socket's `sendResize` answer, and the
// ownership verdict. All four are stubbed here, so these tests pin the MACHINE
// (the hold, the dedupe, the plan) without a pane, a socket, or a canvas.
class TermFake {
  rows = 24
  cols = 80
  buffer: { active: { type: "normal" | "alternate" } } = {
    active: { type: "normal" },
  }
  resizeListeners: (() => void)[] = []
  writes: (() => void)[] = []
  onResize(cb: () => void) {
    this.resizeListeners.push(cb)
    return {
      dispose: () => {
        this.resizeListeners = this.resizeListeners.filter((l) => l !== cb)
      },
    }
  }
  /// A drained write: the callback fires immediately, exactly as the stubbed
  /// terminal in the pane's own suites does.
  write(_data: unknown, cb?: () => void) {
    if (cb) cb()
  }
  /// How many times `resize` was called, so idempotence is checkable.
  resizes = 0
  /// xterm's own signature is resize(columns, rows).
  resize(cols: number, rows: number) {
    this.resizes++
    if (this.cols === cols && this.rows === rows) return
    this.regrid(rows, cols)
  }
  regrid(rows: number, cols: number) {
    this.rows = rows
    this.cols = cols
    for (const cb of [...this.resizeListeners]) cb()
  }
}

class FitFake {
  fits = 0
  /// Arm the NEXT fit to re-grid the terminal, the way a real fit does once the
  /// cell metrics or the container move under it.
  next: { rows: number; cols: number } | null = null
  constructor(private term: TermFake) {}
  fit() {
    this.fits++
    const next = this.next
    if (next) {
      this.next = null
      this.term.regrid(next.rows, next.cols)
    }
  }
}

/// Take the first-frame resize out of the way for the tests that are about
/// something else: land it on the RECONNECT plan (one plain resize, no jiggle)
/// and forget what it sent. Without this the 250ms no-first-frame fallback
/// fires inside every `advanceTimersByTime` and its jiggle shows up in `sent`.
function settleFirstFrame(
  coord: ReturnType<typeof createResizeCoordinator>,
  sent: unknown[],
) {
  coord.noteOpen(false)
  coord.firstFrameLanded()
  sent.length = 0
}

function setup(
  opts: {
    owner?: boolean
    wire?: boolean
    flagged?: boolean
    onScreen?: boolean
    rowConfirmed?: boolean
  } = {},
) {
  const term = new TermFake()
  const fit = new FitFake(term)
  const sent: { rows: number; cols: number }[] = []
  const relayouts: number[] = []
  let owner = opts.owner ?? true
  let wire = opts.wire ?? true
  let flagged = opts.flagged ?? false
  let onScreen = opts.onScreen ?? true
  let rowConfirmed = opts.rowConfirmed ?? true
  const coord = createResizeCoordinator({
    term: term as unknown as Terminal,
    fit: fit as unknown as FitAddon,
    sendResize: (rows, cols) => {
      if (!wire) return false
      sent.push({ rows, cols })
      return true
    },
    isOwner: () => owner,
    lastSendWasFlagged: () => flagged,
    onViewerLayout: () => relayouts.push(1),
    onScreen: () => onScreen,
    rowConfirmed: () => rowConfirmed,
  })
  return {
    term,
    fit,
    sent,
    coord,
    relayouts,
    setOwner: (v: boolean) => {
      owner = v
    },
    setWire: (v: boolean) => {
      wire = v
    },
    setFlagged: (v: boolean) => {
      flagged = v
    },
    setOnScreen: (v: boolean) => {
      onScreen = v
    },
    setRowConfirmed: (v: boolean) => {
      rowConfirmed = v
    },
  }
}

let observed: Element[] = []
let observers: ResizeObserverStub[] = []
class ResizeObserverStub {
  constructor(private cb: () => void) {
    observers.push(this)
  }
  observe(el: Element) {
    observed.push(el)
  }
  disconnect() {}
  fire() {
    this.cb()
  }
}

beforeEach(() => {
  vi.useFakeTimers()
  observed = []
  observers = []
  vi.stubGlobal("ResizeObserver", ResizeObserverStub)
  vi.stubGlobal("requestAnimationFrame", (cb: () => void) => {
    return setTimeout(cb, 0) as unknown as number
  })
  vi.stubGlobal("cancelAnimationFrame", (h: number) => clearTimeout(h))
})
afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

describe("the resize coordinator's record of what the PTY was told", () => {
  it("does not record a resize the OWNER GATE dropped, so it is re-sent once ownership returns", () => {
    const { term, fit, coord, sent, setOwner } = setup({ owner: false })
    coord.start(document.createElement("div"))
    fit.next = { rows: 30, cols: 100 }
    fit.fit()
    vi.advanceTimersByTime(500)
    expect(sent).toEqual([])
    setOwner(true)
    // The same size again: it only reaches the wire because the drop was never
    // booked as a send.
    term.regrid(30, 100)
    term.regrid(30, 101)
    vi.advanceTimersByTime(500)
    expect(sent.at(-1)).toEqual({ rows: 30, cols: 101 })
  })

  it("does not record a resize the SOCKET dropped, so it is re-sent once it reopens", () => {
    const { term, coord, sent, setWire } = setup({ wire: false })
    coord.start(document.createElement("div"))
    settleFirstFrame(coord, sent)
    term.regrid(30, 100)
    vi.advanceTimersByTime(500)
    expect(sent).toEqual([])
    setWire(true)
    // A LATER debounce of the very same geometry still sends: nothing was
    // booked, so the dedupe has nothing to suppress against.
    term.regrid(24, 80)
    term.regrid(30, 100)
    vi.advanceTimersByTime(500)
    expect(sent.at(-1)).toEqual({ rows: 30, cols: 100 })
  })

  // A FLAGGED FRAME IS A REQUEST, NOT A FACT. A take-over claim can be refused
  // whole (a self-succession whose named predecessor no longer holds the pty),
  // and a refusal applies NOTHING, geometry included. Booking the geometry as
  // delivered would then let the dedupe suppress every re-assert of it, leaving
  // the child drawing for a viewport nobody is looking at.
  it("does not book the geometry of a FLAGGED send until the wire confirms it", () => {
    const { term, coord, sent, setFlagged } = setup()
    coord.start(document.createElement("div"))
    settleFirstFrame(coord, sent)
    setFlagged(true)
    term.regrid(30, 100)
    vi.advanceTimersByTime(500)
    expect(sent).toEqual([{ rows: 30, cols: 100 }])
    // The same geometry again: it still reaches the wire, because nothing has
    // confirmed that the first one was applied.
    setFlagged(false)
    term.regrid(24, 80)
    term.regrid(30, 100)
    vi.advanceTimersByTime(500)
    expect(sent).toEqual([
      { rows: 30, cols: 100 },
      { rows: 30, cols: 100 },
    ])
  })

  it("books the geometry a flagged claim asked for once the pty reports it", () => {
    const { term, coord, sent, setFlagged } = setup()
    coord.start(document.createElement("div"))
    settleFirstFrame(coord, sent)
    setFlagged(true)
    term.regrid(30, 100)
    vi.advanceTimersByTime(500)
    expect(sent).toHaveLength(1)
    // The server applied it and says so, on the handshake or a `size` event.
    setFlagged(false)
    coord.noteRemoteGrid({ rows: 30, cols: 100 })
    // Nothing to re-assert now: the record and the pty agree.
    term.regrid(24, 80)
    term.regrid(30, 100)
    vi.advanceTimersByTime(500)
    expect(sent).toHaveLength(1)
  })

  it("sends nothing when the geometry has not moved since the last send", () => {
    const { term, coord, sent } = setup()
    coord.start(document.createElement("div"))
    settleFirstFrame(coord, sent)
    term.regrid(30, 100)
    vi.advanceTimersByTime(500)
    expect(sent).toHaveLength(1)
    // xterm only fires onResize on a real change, but the debounce can be armed
    // by the observer too; the dedupe is what keeps a no-op fit off the wire.
    coord.setHolding(false, "touch")
    vi.advanceTimersByTime(500)
    expect(sent).toHaveLength(1)
  })
})

describe("the grid the attach replay is parsed at", () => {
  it("adopts the pty's grid from the handshake, owner included", () => {
    // The replay is a repaint DRAWN FOR the pty's grid, absolute cursor
    // addressing and all. Parsing it in a taller terminal parks the cursor
    // short of the bottom, and the live bytes that follow overwrite the last
    // rows the replay drew instead of scrolling past them: exactly
    // (ours - theirs) lines are destroyed. So the terminal takes the child's
    // geometry before the bytes land, whoever is driving.
    const { coord, term } = setup()
    coord.start(document.createElement("div"))
    term.regrid(46, 84)
    coord.noteRemoteGrid({ rows: 41, cols: 84 }, true)
    expect({ rows: term.rows, cols: term.cols }).toEqual({ rows: 41, cols: 84 })
  })

  it("does not adopt an owner's later size reports, which are its own echo", () => {
    // Only the handshake precedes a replay. Every later `size` event is the
    // pty answering a resize this client asked for, and re-grinding the
    // terminal to it would undo the fit that asked.
    const { coord, term } = setup()
    coord.start(document.createElement("div"))
    term.regrid(46, 84)
    coord.noteRemoteGrid({ rows: 41, cols: 84 })
    expect({ rows: term.rows, cols: term.cols }).toEqual({ rows: 46, cols: 84 })
  })

  it("claims nothing by adopting: the adopted grid never reaches the wire", () => {
    // The adoption re-grids the terminal, and xterm answers a re-grid with its
    // own resize event, which arms the debounced send. Booking the adopted
    // grid as what the pty was last told is what keeps that settle silent: a
    // resize frame is a CLAIM, and claiming the child's own size back at it
    // says nothing and costs a SIGWINCH.
    const { coord, term, sent } = setup()
    coord.start(document.createElement("div"))
    settleFirstFrame(coord, sent)
    term.regrid(46, 84)
    vi.advanceTimersByTime(500)
    sent.length = 0
    coord.noteRemoteGrid({ rows: 41, cols: 84 }, true)
    vi.advanceTimersByTime(500)
    expect(sent).toEqual([])
  })
})

describe("holding the adopted grid until the replay has landed", () => {
  it("refuses every local fit between the handshake and the replay", () => {
    // Adopting is not enough on its own. The mount's own observer callback,
    // the font refit and any container settling all fit the terminal back to
    // this viewport, and one of them landing in the window puts the grid back
    // exactly where the replay loses its lines. Measured: the loss came back
    // on roughly one load in five with only the adoption in place.
    const { coord, term, fit } = setup()
    coord.start(document.createElement("div"))
    coord.noteOpen(true)
    term.regrid(46, 84)
    coord.noteRemoteGrid({ rows: 41, cols: 84 }, true)
    expect(term.rows).toBe(41)
    fit.next = { rows: 46, cols: 84 }
    observers[0].fire()
    vi.advanceTimersByTime(20)
    expect(term.rows).toBe(41)
    coord.refitForFonts()
    expect(term.rows).toBe(41)
  })

  it("fits back the moment the replay lands, and tells the child", () => {
    const { coord, term, fit, sent } = setup()
    coord.start(document.createElement("div"))
    coord.noteOpen(false)
    term.regrid(46, 84)
    sent.length = 0
    coord.noteRemoteGrid({ rows: 41, cols: 84 }, true)
    expect(term.rows).toBe(41)
    fit.next = { rows: 46, cols: 84 }
    coord.firstFrameLanded()
    expect(term.rows).toBe(46)
    expect(sent).toEqual([{ rows: 46, cols: 84 }])
  })

  it("measures the no-first-frame fallback from the handshake, not the mount", () => {
    // THE RACE THAT SURVIVED THE HOLD. The fallback is armed when the pane
    // mounts, but the socket's handshake lands a couple of hundred
    // milliseconds later and the replay behind it later still. On a slow open
    // the timer fired first, released the hold, fitted back to this viewport,
    // and the replay arrived into the grid it was not drawn for: the same five
    // lines, on roughly one load in ten. The open's clock starts when the
    // connection speaks, not when the component mounted.
    const { coord, term, fit } = setup()
    coord.start(document.createElement("div"))
    coord.noteOpen(false)
    term.regrid(46, 84)
    vi.advanceTimersByTime(240)
    coord.noteRemoteGrid({ rows: 41, cols: 84 }, true)
    fit.next = { rows: 46, cols: 84 }
    // Past the deadline the MOUNT armed: the replay is still owed, so the
    // adopted grid stands.
    vi.advanceTimersByTime(30)
    expect(term.rows).toBe(41)
    // Past the deadline the HANDSHAKE armed: nothing came, so the pane stops
    // waiting and sizes itself.
    vi.advanceTimersByTime(300)
    expect(term.rows).toBe(46)
  })

  it("closes the window even when no first frame ever arrives", () => {
    // A freshly launched agent can emit nothing at all. The fallback timer is
    // what keeps the hold from outliving the open it belongs to.
    const { coord, term, fit } = setup()
    coord.start(document.createElement("div"))
    coord.noteOpen(false)
    term.regrid(46, 84)
    coord.noteRemoteGrid({ rows: 41, cols: 84 }, true)
    fit.next = { rows: 46, cols: 84 }
    vi.advanceTimersByTime(1000)
    expect(term.rows).toBe(46)
  })

  it("holds for a handshake that lands after the fallback already fired", () => {
    // THE SLOW LINK. The fallback answers "has this connection said anything",
    // so on a long round trip it can come due before the handshake does. The
    // hold is owed to the REPLAY, which has still not been parsed, so the
    // handshake takes it whatever the fallback did in the meantime, and the
    // open owes its first-frame resize again.
    const { coord, term, fit, sent } = setup()
    coord.start(document.createElement("div"))
    coord.noteOpen(false)
    term.regrid(46, 84)
    vi.advanceTimersByTime(260)
    sent.length = 0
    coord.noteRemoteGrid({ rows: 41, cols: 84 }, true)
    expect(term.rows).toBe(41)
    // Every local fit is still refused, exactly as on a prompt handshake.
    fit.next = { rows: 46, cols: 84 }
    observers[0].fire()
    vi.advanceTimersByTime(20)
    expect(term.rows).toBe(41)
    // And the replay's own callback fits back and tells the child.
    coord.firstFrameLanded()
    expect(term.rows).toBe(46)
    expect(sent).toEqual([{ rows: 46, cols: 84 }])
  })

  it("ends a slow reconnect at this viewport, with the child told the same", () => {
    // The reconnect flavor of the same race: the socket bounces inside the
    // window, so the hold the old open took is not this one's, and the new
    // handshake's own hold is what the new replay is parsed under.
    const { coord, term, fit, sent } = setup()
    coord.start(document.createElement("div"))
    coord.noteOpen(false)
    term.regrid(46, 84)
    vi.advanceTimersByTime(260)
    coord.noteRemoteGrid({ rows: 41, cols: 84 }, true)
    expect(term.rows).toBe(41)
    coord.noteOpen(false)
    coord.noteRemoteGrid({ rows: 41, cols: 84 }, true)
    fit.next = { rows: 46, cols: 84 }
    observers[0].fire()
    vi.advanceTimersByTime(20)
    expect(term.rows).toBe(41)
    sent.length = 0
    coord.firstFrameLanded()
    expect(term.rows).toBe(46)
    expect(sent).toEqual([{ rows: 46, cols: 84 }])
  })

  it("ignores a superseded open's fallback timer", () => {
    // The hold and its timer belong to one open. A timer armed under the
    // previous one firing during this one would release a hold it never took
    // and drop this replay into the wrong grid.
    const { coord, term, fit } = setup()
    coord.start(document.createElement("div"))
    coord.noteOpen(false)
    term.regrid(46, 84)
    vi.advanceTimersByTime(200)
    coord.noteRemoteGrid({ rows: 41, cols: 84 }, true)
    vi.advanceTimersByTime(40)
    coord.noteOpen(false)
    coord.noteRemoteGrid({ rows: 41, cols: 84 }, true)
    fit.next = { rows: 46, cols: 84 }
    // Past the previous open's deadline: this open's hold stands.
    vi.advanceTimersByTime(220)
    expect(term.rows).toBe(41)
    // Past its own: it stops waiting and sizes itself.
    vi.advanceTimersByTime(60)
    expect(term.rows).toBe(46)
  })

  it("drops the hold at a new open, whose handshake is still owed", () => {
    const { coord, term, fit } = setup()
    coord.start(document.createElement("div"))
    coord.noteOpen(false)
    term.regrid(46, 84)
    coord.noteRemoteGrid({ rows: 41, cols: 84 }, true)
    expect(term.rows).toBe(41)
    coord.noteOpen(false)
    fit.next = { rows: 46, cols: 84 }
    coord.refitForFonts()
    expect(term.rows).toBe(46)
  })

  it("takes no hold on a handshake whose replay has already been parsed", () => {
    // A hold nobody is going to release would stop this pane fitting for the
    // rest of its life, so it is taken only while a replay is still owed.
    const { coord, term, fit } = setup()
    coord.start(document.createElement("div"))
    coord.noteOpen(false)
    term.regrid(46, 84)
    coord.firstFrameLanded()
    coord.noteRemoteGrid({ rows: 41, cols: 84 }, true)
    fit.next = { rows: 46, cols: 84 }
    coord.refitForFonts()
    expect(term.rows).toBe(46)
  })

  it("adopts nothing from a handshake that reports no grid", () => {
    // The server really does report a null grid, and null is "it could not
    // say". Adopting the grid some earlier connection reported would authorize
    // a re-grid nobody asked for, and hold the pane for a replay drawn at a
    // geometry this handshake never named.
    const { coord, term, fit } = setup()
    coord.start(document.createElement("div"))
    coord.noteOpen(false)
    coord.noteRemoteGrid({ rows: 41, cols: 84 })
    term.regrid(46, 84)
    const fits = fit.fits
    coord.noteRemoteGrid(null, true)
    expect({ rows: term.rows, cols: term.cols }).toEqual({ rows: 46, cols: 84 })
    coord.refitForFonts()
    expect(fit.fits).toBe(fits + 1)
  })
})

describe("the resize coordinator's gesture hold", () => {
  it("performs NO local refit while the gesture holds the pair, then exactly one at the lift", () => {
    const { fit, coord, sent } = setup()
    coord.start(document.createElement("div"))
    settleFirstFrame(coord, sent)
    const before = fit.fits
    coord.setHolding(true, "touch")
    // Two direct sends through the two real paths that take one: a reopen's
    // first frame and a foreground return.
    coord.noteOpen(false)
    coord.firstFrameLanded()
    coord.resyncToForeground()
    vi.advanceTimersByTime(200)
    expect(fit.fits).toBe(before)
    coord.setHolding(false, "touch")
    coord.flushHeld()
    expect(fit.fits).toBe(before + 1)
  })

  it("keeps the FIRST held direct send and drops later ones", () => {
    // The reason the rule is FIRST-wins rather than last: the first-open
    // jiggle's closure is not interchangeable with a plain resize, and a later
    // one overwriting it would silently skip that open's redraw nudge.
    const { term, coord, sent } = setup()
    term.buffer.active.type = "alternate"
    coord.start(document.createElement("div"))
    settleFirstFrame(coord, sent)
    coord.setHolding(true, "touch")
    // The parked jiggle, from a first open.
    coord.noteOpen(true)
    coord.firstFrameLanded()
    // A plain resize arriving behind it, from a foreground return.
    coord.resyncToForeground()
    vi.advanceTimersByTime(200)
    coord.setHolding(false, "touch")
    coord.flushHeld()
    // The jiggle survived: one column down, then back at the step.
    expect(sent).toEqual([{ rows: 24, cols: 79 }])
    vi.advanceTimersByTime(60)
    expect(sent).toEqual([
      { rows: 24, cols: 79 },
      { rows: 24, cols: 80 },
    ])
  })

  it("defers the DEBOUNCED send until the lift, then sends exactly once", () => {
    const { term, coord, sent } = setup()
    coord.start(document.createElement("div"))
    settleFirstFrame(coord, sent)
    coord.setHolding(true, "touch")
    term.regrid(30, 100)
    vi.advanceTimersByTime(500)
    expect(sent).toEqual([])
    coord.setHolding(false, "touch")
    coord.flushHeld()
    // Re-armed through the same debounce, so it is a settle window like any
    // other rather than an immediate send.
    expect(sent).toEqual([])
    vi.advanceTimersByTime(500)
    expect(sent).toEqual([{ rows: 30, cols: 100 }])
  })

  it("sends nothing at a lift that held nothing", () => {
    const { fit, coord, sent } = setup()
    coord.start(document.createElement("div"))
    settleFirstFrame(coord, sent)
    const before = fit.fits
    coord.setHolding(true, "touch")
    coord.setHolding(false, "touch")
    coord.flushHeld()
    vi.advanceTimersByTime(500)
    expect(sent).toEqual([])
    expect(fit.fits).toBe(before)
  })
})

describe("the resize coordinator's holders", () => {
  it("lets no holder release another: the fit and the sends wait for the last one to let go", () => {
    // A layout animation holds the pane while a finger lands and lifts on it.
    const { term, fit, coord, sent } = setup()
    coord.start(document.createElement("div"))
    settleFirstFrame(coord, sent)
    const before = fit.fits
    coord.setHolding(true, "layout")
    coord.setHolding(true, "touch")
    coord.resyncToForeground()
    term.regrid(30, 100)
    vi.advanceTimersByTime(500)
    coord.setHolding(false, "touch")
    coord.flushHeld()
    vi.advanceTimersByTime(500)
    expect(fit.fits).toBe(before)
    expect(sent).toEqual([])

    coord.setHolding(false, "layout")
    coord.flushHeld()
    expect(fit.fits).toBe(before + 1)
    expect(sent).toEqual([{ rows: 30, cols: 100 }])
    vi.advanceTimersByTime(500)
    expect(sent).toEqual([{ rows: 30, cols: 100 }])
  })
})

describe("the resize coordinator while the output is held", () => {
  it("holds a late font load's refit, then fits once after the release", () => {
    const { term, fit, coord, sent } = setup()
    coord.start(document.createElement("div"))
    settleFirstFrame(coord, sent)
    const before = fit.fits
    coord.setHolding(true, "select")
    fit.next = { rows: 30, cols: 100 }
    coord.refitForFonts()
    coord.refitForFonts()
    expect(fit.fits).toBe(before)
    expect(term.cols).toBe(80)
    coord.setHolding(false, "select")
    coord.flushHeld()
    expect(fit.fits).toBe(before + 1)
    expect({ rows: term.rows, cols: term.cols }).toEqual({ rows: 30, cols: 100 })
  })

  it("holds a watcher's font refit and shrink, then runs them once after the release", () => {
    const { term, fit, coord, relayouts } = setup({ owner: false })
    coord.start(document.createElement("div"))
    relayouts.length = 0
    coord.setHolding(true, "select")
    fit.next = { rows: 30, cols: 100 }
    coord.refitForFonts()
    expect(fit.fits).toBe(0)
    expect(relayouts).toEqual([])
    coord.setHolding(false, "select")
    coord.flushHeld()
    expect(fit.fits).toBe(1)
    expect(relayouts).toEqual([1])
    expect({ rows: term.rows, cols: term.cols }).toEqual({ rows: 30, cols: 100 })
  })

  it("holds the fit after open, then fits once after the release", () => {
    const { term, fit, coord } = setup()
    coord.setHolding(true, "select")
    fit.next = { rows: 30, cols: 100 }
    coord.fitAfterOpen()
    expect(fit.fits).toBe(0)
    coord.setHolding(false, "select")
    coord.flushHeld()
    expect(fit.fits).toBe(1)
    expect(term.cols).toBe(100)
  })

  it("holds a demoted pane's adoption of the driver's grid until the release", () => {
    const { term, coord, setOwner } = setup({ owner: true })
    coord.start(document.createElement("div"))
    coord.noteRemoteGrid({ rows: 40, cols: 120 })
    coord.setHolding(true, "select")
    setOwner(false)
    coord.applyViewerGrid()
    expect(term.resizes).toBe(0)
    expect(term.cols).toBe(80)
    coord.setHolding(false, "select")
    coord.flushHeld()
    expect({ rows: term.rows, cols: term.cols }).toEqual({ rows: 40, cols: 120 })
  })
})

describe("the resize coordinator's debounce hold", () => {
  it("performs NO refit during an observer burst, then exactly one fit+send at the settle", () => {
    // A divider drag. The refit must not run per animation frame while the send
    // waits out the debounce, or the local grid runs ahead of the child's for
    // the whole drag and the child's repaints duplicate rows into scrollback.
    const { fit, coord, sent } = setup()
    coord.start(document.createElement("div"))
    settleFirstFrame(coord, sent)
    const ro = observers.at(-1)
    if (!ro) throw new Error("the coordinator never constructed a ResizeObserver")
    const before = fit.fits

    for (let i = 0; i < 10; i++) {
      ro.fire()
      vi.advanceTimersByTime(16)
    }
    expect(fit.fits).toBe(before)
    expect(sent).toEqual([])

    // Coalesced, last geometry wins: the one released fit reads the container
    // as the drag left it.
    fit.next = { rows: 30, cols: 100 }
    vi.advanceTimersByTime(500)
    expect(fit.fits).toBe(before + 1)
    expect(sent).toEqual([{ rows: 30, cols: 100 }])
  })

  it("hands a parked fit to a gesture that starts inside the window, and the lift releases the pair", () => {
    const { fit, coord, sent } = setup()
    coord.start(document.createElement("div"))
    settleFirstFrame(coord, sent)
    const ro = observers.at(-1)
    if (!ro) throw new Error("the coordinator never constructed a ResizeObserver")
    const before = fit.fits

    ro.fire()
    vi.advanceTimersByTime(16)
    expect(fit.fits).toBe(before)

    // The finger lands before the debounce settles: the settle must defer to
    // the gesture rather than let the fit escape on its own.
    coord.setHolding(true, "touch")
    fit.next = { rows: 30, cols: 100 }
    vi.advanceTimersByTime(500)
    expect(fit.fits).toBe(before)
    expect(sent).toEqual([])

    coord.setHolding(false, "touch")
    coord.flushHeld()
    expect(fit.fits).toBe(before + 1)
    // The send re-arms through the ordinary debounce, as the gesture hold has
    // always done.
    expect(sent).toEqual([])
    vi.advanceTimersByTime(500)
    expect(sent).toEqual([{ rows: 30, cols: 100 }])
  })

  it("does not fit twice when a direct send lands on a parked observer refit", () => {
    const { fit, coord, sent } = setup()
    coord.start(document.createElement("div"))
    settleFirstFrame(coord, sent)
    const ro = observers.at(-1)
    if (!ro) throw new Error("the coordinator never constructed a ResizeObserver")
    const before = fit.fits

    ro.fire()
    vi.advanceTimersByTime(16)
    expect(fit.fits).toBe(before)

    // A direct send fits for itself, which satisfies the parked refit.
    coord.noteOpen(false)
    coord.firstFrameLanded()
    expect(fit.fits).toBe(before + 1)
    vi.advanceTimersByTime(500)
    expect(fit.fits).toBe(before + 1)
  })
})

describe("the resize coordinator's first-frame plan", () => {
  it("jiggles the width down one column and back on the very first open over the alternate screen", () => {
    const { term, coord, sent } = setup()
    term.buffer.active.type = "alternate"
    coord.start(document.createElement("div"))
    coord.noteOpen(true)
    coord.firstFrameLanded()
    expect(sent).toEqual([{ rows: 24, cols: 79 }])
    vi.advanceTimersByTime(60)
    expect(sent).toEqual([
      { rows: 24, cols: 79 },
      { rows: 24, cols: 80 },
    ])
  })

  it("sends a single plain resize on a RECONNECT and never jiggles", () => {
    const { coord, sent } = setup()
    coord.start(document.createElement("div"))
    coord.noteOpen(false)
    coord.firstFrameLanded()
    vi.advanceTimersByTime(500)
    expect(sent).toEqual([{ rows: 24, cols: 80 }])
  })

  it("is idempotent per open: a second first-frame landing does nothing", () => {
    const { coord, sent } = setup()
    coord.start(document.createElement("div"))
    coord.noteOpen(false)
    coord.firstFrameLanded()
    coord.firstFrameLanded()
    expect(sent).toHaveLength(1)
  })

  it("fires the fallback for a session that emits no first frame at all", () => {
    // Measured from the OPEN, never the mount: the pane exists before there is
    // a connection to ask "have you gone quiet" about.
    const { coord, sent } = setup()
    coord.start(document.createElement("div"))
    coord.noteOpen(false)
    expect(coord.needsFirstFrameResize()).toBe(true)
    vi.advanceTimersByTime(250)
    expect(sent).toHaveLength(1)
    expect(coord.needsFirstFrameResize()).toBe(false)
  })

  it("takes the gesture hold for the jiggle's own 60ms continuation", () => {
    const { term, coord, sent } = setup()
    term.buffer.active.type = "alternate"
    coord.start(document.createElement("div"))
    coord.noteOpen(true)
    coord.firstFrameLanded()
    expect(sent).toEqual([{ rows: 24, cols: 79 }])
    // A gesture that starts INSIDE the jiggle window must not catch the
    // continuation's SIGWINCH mid-stream.
    coord.setHolding(true, "touch")
    vi.advanceTimersByTime(60)
    expect(sent).toHaveLength(1)
    coord.setHolding(false, "touch")
    coord.flushHeld()
    expect(sent).toEqual([
      { rows: 24, cols: 79 },
      { rows: 24, cols: 80 },
    ])
  })
})

describe("the resize coordinator's foreground re-assert", () => {
  it("re-sends an UNCHANGED size, bypassing the dedupe", () => {
    const { term, coord, sent } = setup()
    coord.start(document.createElement("div"))
    settleFirstFrame(coord, sent)
    term.regrid(30, 100)
    vi.advanceTimersByTime(500)
    expect(sent).toHaveLength(1)
    coord.resyncToForeground()
    vi.advanceTimersByTime(500)
    expect(sent).toEqual([
      { rows: 30, cols: 100 },
      { rows: 30, cols: 100 },
    ])
  })

  it("defers to the lift when it lands mid-gesture", () => {
    const { coord, sent } = setup()
    coord.start(document.createElement("div"))
    settleFirstFrame(coord, sent)
    coord.setHolding(true, "touch")
    coord.resyncToForeground()
    vi.advanceTimersByTime(500)
    expect(sent).toEqual([])
    coord.setHolding(false, "touch")
    coord.flushHeld()
    expect(sent).toEqual([{ rows: 24, cols: 80 }])
  })
})

describe("the resize coordinator's teardown", () => {
  it("observes the container it was started on", () => {
    const { coord } = setup()
    const container = document.createElement("div")
    coord.start(container)
    expect(observed).toEqual([container])
  })

  it("drops every timer and subscription it armed", () => {
    const { term, coord, sent } = setup()
    coord.start(document.createElement("div"))
    settleFirstFrame(coord, sent)
    term.regrid(30, 100)
    coord.resyncToForeground()
    coord.dispose()
    vi.advanceTimersByTime(1000)
    expect(sent).toEqual([])
    expect(term.resizeListeners).toEqual([])
  })
})

// VIEWER MODE: the whole point of the faithful watcher view. One pty has one
// grid, the owner's, and a watcher rendering the same bytes at a different one
// is rendering wrapped, clamped output into a scrollback nothing cleans up. So
// a watcher stops deciding its own geometry: it never fits to its container,
// never sends, and re-grids to whatever the wire says the pty is.
describe("the resize coordinator in VIEWER mode", () => {
  /// A watcher: anybody who is not the driver. There is no preference behind
  /// the mode any more, so this is the whole of it.
  const watcher = () => setup({ owner: false })

  it("never fits to its container, and recomputes the shrink instead", () => {
    const { fit, coord, relayouts } = watcher()
    coord.start(document.createElement("div"))
    expect(fit.fits).toBe(0)
    observers[0].fire()
    vi.advanceTimersByTime(500)
    expect(fit.fits).toBe(0)
    // The layout signal is not dropped: it is answered by the pane's font
    // shrink, which is what the container's size decides in this mode.
    expect(relayouts.length).toBeGreaterThan(0)
  })

  it("never sends, on any path", () => {
    const { coord, sent, term } = watcher()
    coord.start(document.createElement("div"))
    coord.noteOpen(true)
    coord.firstFrameLanded()
    coord.resyncToForeground()
    coord.noteRemoteGrid({ rows: 40, cols: 120 })
    term.regrid(40, 120)
    vi.advanceTimersByTime(1000)
    expect(sent).toEqual([])
  })

  it("adopts the grid the wire reports, on the handshake seed and on a change", () => {
    const { coord, term } = watcher()
    coord.start(document.createElement("div"))
    coord.noteRemoteGrid({ rows: 40, cols: 120 })
    expect({ rows: term.rows, cols: term.cols }).toEqual({ rows: 40, cols: 120 })
    coord.noteRemoteGrid({ rows: 50, cols: 132 })
    expect({ rows: term.rows, cols: term.cols }).toEqual({ rows: 50, cols: 132 })
  })

  it("is idempotent: re-adopting the same grid re-grids nothing", () => {
    const { coord, term } = watcher()
    coord.start(document.createElement("div"))
    coord.noteRemoteGrid({ rows: 40, cols: 120 })
    const resizes = term.resizes
    coord.noteRemoteGrid({ rows: 40, cols: 120 })
    coord.applyViewerGrid()
    expect(term.resizes).toBe(resizes)
  })

  it("reads a null grid as 'nothing known', never as agreement", () => {
    const { coord, term } = watcher()
    coord.start(document.createElement("div"))
    coord.noteRemoteGrid({ rows: 40, cols: 120 })
    coord.noteRemoteGrid(null)
    expect({ rows: term.rows, cols: term.cols }).toEqual({ rows: 40, cols: 120 })
  })

  it("adopts on DEMOTION, from the grid it recorded while it was the owner", () => {
    const { coord, term, setOwner } = setup({ owner: true })
    coord.start(document.createElement("div"))
    // The owner is told its own applied grid too, and records it without
    // adopting anything.
    coord.noteRemoteGrid({ rows: 40, cols: 120 })
    expect(term.cols).toBe(80)
    setOwner(false)
    coord.applyViewerGrid()
    expect({ rows: term.rows, cols: term.cols }).toEqual({ rows: 40, cols: 120 })
  })

  it("fits for new cell metrics while the wire has named no grid, and sends nothing", () => {
    // A watcher renders faithfully only once it knows what to be faithful TO.
    // Before the wire has named a grid there is nothing to adopt, so its own
    // viewport is the only geometry it has and new cell metrics still need a
    // fit. It is still not the driver, so nothing goes out.
    const { coord, term, fit, sent } = watcher()
    coord.start(document.createElement("div"))
    fit.next = { rows: 30, cols: 100 }
    coord.refitForFonts()
    expect({ rows: term.rows, cols: term.cols }).toEqual({ rows: 30, cols: 100 })
    vi.advanceTimersByTime(1000)
    expect(sent).toEqual([])
  })

  it("does not fit for new cell metrics once the wire has named a grid", () => {
    // With a grid to be faithful to, the answer to new metrics is the pane's
    // font shrink, never a fit: fitting is the divergence the faithful view
    // exists to remove.
    const { coord, fit, relayouts } = watcher()
    coord.start(document.createElement("div"))
    coord.noteRemoteGrid({ rows: 40, cols: 120 })
    const fits = fit.fits
    coord.refitForFonts()
    expect(fit.fits).toBe(fits)
    expect(relayouts.length).toBeGreaterThan(0)
  })

  it("returns to fitting and sending on PROMOTION, through the existing path", () => {
    // A take-over bounces the socket; the new connection's first frame is what
    // fits and claims. Nothing new was added for promotion, so this pins that
    // the existing path still produces exactly one fit and one send.
    const { coord, fit, sent, term, setOwner } = watcher()
    coord.start(document.createElement("div"))
    coord.noteRemoteGrid({ rows: 40, cols: 120 })
    expect(fit.fits).toBe(0)
    setOwner(true)
    coord.noteOpen(false)
    coord.firstFrameLanded()
    expect(fit.fits).toBe(1)
    expect(sent).toEqual([{ rows: term.rows, cols: term.cols }])
  })
})


// THE QUESTION THE PANE ASKS ON ITS WAY BACK TO THE FOREGROUND. A pty socket
// that opens while the page is hidden asserts no size, because a hidden tab is
// not the owner and a resize frame is a claim; the open handler has already run
// by the time the page is visible, so without this the pane would sit there
// watching a pty nobody owns.
describe("whether an open has asserted a size at all", () => {
  it("is false from the open until a frame actually goes out", () => {
    const { coord, sent } = setup()
    coord.start(document.createElement("div"))
    coord.noteOpen(false)
    expect(coord.sizeSentSinceOpen()).toBe(false)
    coord.firstFrameLanded()
    expect(sent).toHaveLength(1)
    expect(coord.sizeSentSinceOpen()).toBe(true)
    // A reopen starts the question over.
    coord.noteOpen(false)
    expect(coord.sizeSentSinceOpen()).toBe(false)
  })

  it("stays false for a watcher, whose sends are gated on ownership", () => {
    const { coord, sent } = setup({ owner: false })
    coord.start(document.createElement("div"))
    coord.noteOpen(false)
    coord.firstFrameLanded()
    expect(sent).toEqual([])
    expect(coord.sizeSentSinceOpen()).toBe(false)
  })

  it("stays false when the socket swallowed the frame", () => {
    const { coord, setWire } = setup()
    coord.start(document.createElement("div"))
    setWire(false)
    coord.noteOpen(false)
    coord.firstFrameLanded()
    expect(coord.sizeSentSinceOpen()).toBe(false)
  })
})

// A part kept mounted off screen is a real pane with a real box: once its row is
// this page's it fits and resizes like any owner, but it never makes the FIRST
// claim of a row, because a resize frame is a claim and that claim belongs to
// the part on screen.
describe("a pane kept mounted off screen", () => {
  it("fits its box and sends that grid when its row is this page's", () => {
    const { coord, term, fit, sent } = setup({ onScreen: false, rowConfirmed: true })
    coord.start(document.createElement("div"))
    settleFirstFrame(coord, sent)
    fit.next = { rows: 30, cols: 100 }
    observers[0].fire()
    vi.advanceTimersByTime(1000)
    expect(term.rows).toBe(30)
    expect(sent).toEqual([{ rows: 30, cols: 100 }])
  })

  it("sends a usable grid on its first frame when mounted hidden over its own row", () => {
    const { coord, sent } = setup({ onScreen: false, rowConfirmed: true })
    coord.start(document.createElement("div"))
    coord.noteOpen(false)
    coord.firstFrameLanded()
    expect(sent).toEqual([{ rows: 24, cols: 80 }])
  })

  it("adopts the handshake and later size reports while it watches, hidden", () => {
    const { coord, term } = setup({ owner: false, onScreen: false })
    coord.start(document.createElement("div"))
    coord.noteOpen(true)
    coord.noteRemoteGrid({ rows: 40, cols: 120 }, true)
    expect([term.rows, term.cols]).toEqual([40, 120])
    coord.firstFrameLanded()
    coord.noteRemoteGrid({ rows: 20, cols: 70 })
    expect([term.rows, term.cols]).toEqual([20, 70])
  })

  it("sends no plain resize over a row nobody drives, and renders at the handshake grid", () => {
    const { coord, term, fit, sent, setRowConfirmed } = setup({
      onScreen: false,
      rowConfirmed: false,
    })
    coord.start(document.createElement("div"))
    coord.noteOpen(true)
    coord.noteRemoteGrid({ rows: 40, cols: 120 }, true)
    coord.firstFrameLanded()
    observers[0].fire()
    vi.advanceTimersByTime(1000)
    expect(sent).toEqual([])
    expect([term.rows, term.cols]).toEqual([40, 120])
    const fitsWhileWatching = fit.fits

    // The part on screen claims the row, which names this page's driver id.
    setRowConfirmed(true)
    fit.next = { rows: 30, cols: 100 }
    coord.refitForFonts()
    vi.advanceTimersByTime(1000)
    expect(fit.fits).toBeGreaterThan(fitsWhileWatching)
    expect(sent).toEqual([{ rows: 30, cols: 100 }])
  })

  it("claims through the ordinary plain resize once it comes on screen", () => {
    const { coord, sent, setOnScreen } = setup({ onScreen: false, rowConfirmed: false })
    coord.start(document.createElement("div"))
    coord.noteOpen(false)
    coord.firstFrameLanded()
    expect(sent).toEqual([])
    setOnScreen(true)
    coord.resyncToForeground()
    vi.advanceTimersByTime(1000)
    expect(sent).toEqual([{ rows: 24, cols: 80 }])
  })
})
