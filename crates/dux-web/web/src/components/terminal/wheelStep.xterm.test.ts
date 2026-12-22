// @vitest-environment jsdom
import { Terminal } from "@xterm/xterm"
import { afterEach, beforeEach, describe, expect, it } from "vitest"

import { attachWheelStepRepeat } from "@/lib/termmouse"
import { WHEEL_SCROLL_SENSITIVITY } from "./constants"

// Drives the real `@xterm/xterm` with wheel events and counts what it sends the
// program. xterm turns a wheel event into at most one report (a program that
// asked for the wheel) or one arrow key (a full-window program that did not),
// whatever the amount: pixel amounts build up in `CoreMouseService`'s partial
// line, so a trackpad's small steps send one now and then.

// A wheel step down at the first cell, as an SGR report and as the down arrow.
const REPORT = "\x1b[<65;1;1M"
const DOWN_ARROW = "\x1b[B"

function stubMatchMedia(): () => void {
  const previous = Object.getOwnPropertyDescriptor(window, "matchMedia")
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: (query: string) =>
      ({
        matches: false,
        media: query,
        onchange: null,
        addListener() {},
        removeListener() {},
        addEventListener() {},
        removeEventListener() {},
        dispatchEvent: () => false,
      }) as unknown as MediaQueryList,
  })
  return () => {
    if (previous) Object.defineProperty(window, "matchMedia", previous)
    else delete (window as { matchMedia?: unknown }).matchMedia
  }
}

let restoreMedia: (() => void) | null = null
const cleanups: (() => void)[] = []

beforeEach(() => {
  restoreMedia = stubMatchMedia()
})

afterEach(() => {
  for (const cleanup of cleanups.splice(0)) cleanup()
  restoreMedia?.()
  restoreMedia = null
  document.body.innerHTML = ""
})

const CELL_W = 10
const CELL_H = 20

// jsdom paints nothing, so xterm measures a 0x0 cell and sends no report; this
// gives it the cell size a browser would measure, through its own services.
function giveCellSize(term: Terminal) {
  const core = (
    term as unknown as {
      _core: {
        _renderService: {
          _renderer: {
            value: {
              dimensions: {
                device: { cell: { height: number } }
                css: {
                  cell: { width: number; height: number }
                  canvas: { width: number; height: number }
                }
              }
            }
          }
        }
        _charSizeService: { width: number; height: number }
      }
    }
  )._core
  const dims = core._renderService._renderer.value.dimensions
  dims.device.cell.height = CELL_H
  dims.css.cell.width = CELL_W
  dims.css.cell.height = CELL_H
  dims.css.canvas.width = 80 * CELL_W
  dims.css.canvas.height = 24 * CELL_H
  core._charSizeService.width = CELL_W
  core._charSizeService.height = CELL_H
}

// A terminal showing `screen` (the escape sequences a program sent), with the
// wheel step repeat attached or not, and what it sent the program so far.
async function pane(screen: string, repeat: boolean) {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const term = new Terminal({
    cols: 80,
    rows: 24,
    scrollSensitivity: WHEEL_SCROLL_SENSITIVITY,
  })
  term.open(host)
  cleanups.push(() => term.dispose())
  const sent: string[] = []
  term.onData((data) => sent.push(data))
  await new Promise<void>((resolve) => term.write(screen, resolve))
  giveCellSize(term)
  if (repeat) attachWheelStepRepeat(term, WHEEL_SCROLL_SENSITIVITY)
  const wheel = (init: WheelEventInit) =>
    term.element?.dispatchEvent(
      new WheelEvent("wheel", {
        bubbles: true,
        cancelable: true,
        clientX: 5,
        clientY: 5,
        ...init,
      }),
    )
  return { term, sent, wheel }
}

const ASKS_FOR_THE_MOUSE = "\x1b[?1000h\x1b[?1006h"
const FULL_WINDOW = "\x1b[?1049h"
const FULL_WINDOW_ASKING_FOR_CLICKS_ONLY = "\x1b[?9h\x1b[?1049h"

const LINE = 1
const PAGE = 2

describe("a wheel step over a program that asked for the mouse", () => {
  it.each([
    ["a mouse wheel's 100 pixel step", { deltaY: 100 }],
    ["a mouse wheel's three lines", { deltaY: 3, deltaMode: LINE }],
    ["a page", { deltaY: 1, deltaMode: PAGE }],
  ])("sends %s as three reports", async (_what, init) => {
    const { sent, wheel } = await pane(ASKS_FOR_THE_MOUSE, true)
    wheel(init)
    expect(sent).toEqual(Array(WHEEL_SCROLL_SENSITIVITY).fill(REPORT))
  })

  it("sends a trackpad's stream of small pixel amounts no faster than xterm does alone", async () => {
    const plain = await pane(ASKS_FOR_THE_MOUSE, false)
    const repeated = await pane(ASKS_FOR_THE_MOUSE, true)
    for (let n = 0; n < 60; n += 1) {
      plain.wheel({ deltaY: 4 })
      repeated.wheel({ deltaY: 4 })
    }
    expect(plain.sent.length).toBeGreaterThan(0)
    expect(repeated.sent).toEqual(plain.sent)
  })

  it("leaves a sideways wheel and a shifted one at nothing", async () => {
    const { sent, wheel } = await pane(ASKS_FOR_THE_MOUSE, true)
    wheel({ deltaX: 100 })
    wheel({ deltaY: 100, shiftKey: true })
    expect(sent).toEqual([])
  })
})

describe("a wheel step over a full-window program that did not ask for the wheel", () => {
  it.each([
    ["a program that asked for nothing", FULL_WINDOW],
    ["a program that asked for clicks only", FULL_WINDOW_ASKING_FOR_CLICKS_ONLY],
  ])("sends %s three arrow keys for a mouse wheel's step", async (_what, screen) => {
    const { sent, wheel } = await pane(screen, true)
    wheel({ deltaY: 100 })
    expect(sent).toEqual(Array(WHEEL_SCROLL_SENSITIVITY).fill(DOWN_ARROW))
  })

  it("sends a trackpad's stream of small pixel amounts no faster than xterm does alone", async () => {
    const plain = await pane(FULL_WINDOW, false)
    const repeated = await pane(FULL_WINDOW, true)
    for (let n = 0; n < 60; n += 1) {
      plain.wheel({ deltaY: 4 })
      repeated.wheel({ deltaY: 4 })
    }
    expect(plain.sent.length).toBeGreaterThan(0)
    expect(repeated.sent).toEqual(plain.sent)
  })
})

describe("a wheel step over a program on the main screen that did not ask for the wheel", () => {
  it("is left to the scrollback and sends the program nothing", async () => {
    const { sent, wheel } = await pane("history\r\n".repeat(60), true)
    wheel({ deltaY: 100 })
    expect(sent).toEqual([])
  })
})
