// @vitest-environment jsdom
import { Terminal } from "@xterm/xterm"
import type { FitAddon } from "@xterm/addon-fit"
import { afterEach, beforeEach, describe, expect, it } from "vitest"

import { createAttachReplay } from "./attachReplay"
import { createResizeCoordinator } from "./resizeCoordinator"

// Mounts the real `@xterm/xterm` behind the attach machine and the resize
// coordinator, wired as `socketCallbacks.ts` wires them on a first open, and
// records the resize frames the pane sends after the server's replay parses.
// A width change makes a line-printing CLI such as agy clear the screen and
// print its whole history again, which a person sees as a second load.

// xterm's CoreBrowserService calls the legacy `matchMedia().addListener`, which
// the shared `@/test/matchMedia` stub does not implement.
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

// The opening bytes of `reconnect_main_screen_repaint` and of the alternate
// screen's `synthesize_repaint` in `crates/dux-core/src/pty.rs`.
const MAIN_SCREEN_REPLAY =
  "\x1b[?1049l\x1b[?7h\x1b[?6l\x1b[r\x1b[2J\x1b[3J\x1b[H" +
  "> explain this repository\r\nIt is a terminal UI.\r\n> "
const ALT_SCREEN_REPLAY =
  "\x1b[?1049h\x1b[?6l\x1b[r\x1b[2J\x1b[H\x1b[1;1HAgent\x1b[24;1H> "

async function sentAfterFirstOpen(
  replay: string,
): Promise<{ rows: number; cols: number }[]> {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const term = new Terminal({ cols: 80, rows: 24 })
  term.open(host)
  const sent: { rows: number; cols: number }[] = []
  const resize = createResizeCoordinator({
    term,
    fit: { fit() {} } as unknown as FitAddon,
    sendResize: (rows, cols) => {
      sent.push({ rows, cols })
      return true
    },
    isOwner: () => true,
    onViewerLayout: () => {},
  })
  cleanups.push(() => {
    resize.dispose()
    term.dispose()
  })
  const attach = createAttachReplay({
    term,
    replayGeneration: () => 1,
    needsFirstFrameResize: resize.needsFirstFrameResize,
    firstFrameLanded: resize.firstFrameLanded,
  })
  const { firstOpen } = attach.noteOpen()
  resize.noteOpen(firstOpen)
  attach.onBytes(new TextEncoder().encode(replay))
  await new Promise<void>((resolve) => term.write("", resolve))
  return sent
}

describe("the first open's resize after the replay", () => {
  it("leaves a line-printing CLI's width alone when the pane already matches it", async () => {
    expect(await sentAfterFirstOpen(MAIN_SCREEN_REPLAY)).toEqual([
      { rows: 24, cols: 80 },
    ])
  })

  it("still nudges the width of a CLI that draws the full window", async () => {
    expect(await sentAfterFirstOpen(ALT_SCREEN_REPLAY)).toEqual([
      { rows: 24, cols: 79 },
    ])
  })
})
