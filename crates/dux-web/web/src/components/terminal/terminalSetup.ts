import type { RefObject } from "react"
import { Unicode11Addon } from "@xterm/addon-unicode11"
import { Terminal } from "@xterm/xterm"

import { registerAgentNotifications } from "@/lib/agentNotifications"
import { inactiveCursorStyle } from "@/lib/composebar"
import { isApplePlatform } from "@/lib/platform"
import { repeatReportedWheel } from "@/lib/termmouse"
import { suppressViewerReports } from "@/lib/suppressViewerReports"
import {
  clampTerminalFontSize,
  loadTerminalFontsThenRefit,
  terminalFontFamily,
} from "@/lib/terminalFont"

import {
  WHEEL_SCROLL_SENSITIVITY,
  xtermScrollbarWidth,
} from "./constants"
import { createLinkPress, type LinkPress } from "./linkPress"
import type { Disposable, OwnershipVerdict } from "./channels"
import type { LiveSettings } from "./liveValues"
import type { ResizeCoordinator } from "./resizeCoordinator"
import type { Grid } from "./viewerGrid"
import { attachWebglRenderer } from "./webglRenderer"

export type TerminalSetup = {
  term: Terminal
  links: LinkPress
  isMac: boolean
  fontFamily: string
  fontSize: number
  disposeAgentNotifications: () => void
  disposeOsc8Gate: Disposable
  // WebGL renderer attached in openTerminal, or null when using the DOM renderer.
  renderer: Disposable | null
}

type CreateTerminalSetupOptions = {
  host: HTMLDivElement
  id: string
  live: LiveSettings
  ownership: OwnershipVerdict
}

function resolveTerminalBackground(): string {
  const rawBackground = getComputedStyle(document.documentElement)
    .getPropertyValue("--background")
    .trim()
  let resolvedBackground = "#000000"
  try {
    const canvas = document.createElement("canvas")
    canvas.width = 1
    canvas.height = 1
    const context = canvas.getContext("2d")
    if (context && rawBackground) {
      context.fillStyle = `oklch(${rawBackground})`
      context.fillRect(0, 0, 1, 1)
      const [red, green, blue] = context.getImageData(0, 0, 1, 1).data
      resolvedBackground = `#${red.toString(16).padStart(2, "0")}${green.toString(16).padStart(2, "0")}${blue.toString(16).padStart(2, "0")}`
    }
  } catch {
    // Canvas color resolution is optional; black is the safe xterm fallback.
  }
  return resolvedBackground
}

export function createTerminalSetup(
  options: CreateTerminalSetupOptions,
): TerminalSetup {
  const { host, id, live, ownership } = options
  const background = resolveTerminalBackground()
  host.style.background = background

  const scrollbarWidth = xtermScrollbarWidth()
  const isMac = isApplePlatform()
  const links = createLinkPress({
    hyperlinks: () => live.current.hyperlinks,
    isMac,
  })
  const fontFamily = terminalFontFamily(live.current.fontFamily)
  const fontSize = clampTerminalFontSize(live.current.fontSize)
  const term = new Terminal({
    fontFamily,
    fontSize,
    cursorBlink: true,
    cursorInactiveStyle: inactiveCursorStyle(live.current.composeActive),
    convertEol: false,
    scrollback: live.current.scrollbackLines,
    scrollSensitivity: WHEEL_SCROLL_SENSITIVITY,
    overviewRuler: { width: scrollbarWidth },
    theme: { background },
    macOptionClickForcesSelection: true,
    linkHandler: links.linkHandler,
    // `term.unicode` is a proposed API; reading or setting it throws without this.
    allowProposedApi: true,
  })
  // Match the server's Unicode 11 cell widths: xterm's default Unicode 6 table
  // counts some emoji as 1 cell instead of 2, breaking soft-wrapped replay lines.
  term.loadAddon(new Unicode11Addon())
  term.unicode.activeVersion = "11"
  links.setTerminal(term)
  suppressViewerReports(term)
  term.attachCustomWheelEventHandler((ev) => {
    repeatReportedWheel(
      ev,
      term.element,
      term.modes.mouseTrackingMode,
      WHEEL_SCROLL_SENSITIVITY,
    )
    return true
  })

  const disposeAgentNotifications = registerAgentNotifications(term, {
    enabled: () => live.current.webNotifications,
    title: () => live.current.notifyTitle,
    clipboardMode: () => live.current.clipboardPassthrough,
    tag: () => `dux-agent-${id}`,
    ownsInput: () => ownership.read(),
  })
  const disposeOsc8Gate = term.parser.registerOscHandler(
    8,
    () => !live.current.hyperlinks,
  )

  return {
    term,
    links,
    isMac,
    fontFamily,
    fontSize,
    disposeAgentNotifications,
    disposeOsc8Gate,
    renderer: null,
  }
}

type OpenTerminalOptions = {
  setup: TerminalSetup
  container: HTMLDivElement
  resize: ResizeCoordinator
  termRef: RefObject<Terminal | null>
  noteLocalGrid: (grid: Grid) => void
}

export function openTerminal(options: OpenTerminalOptions): Disposable {
  const {
    setup,
    container,
    resize,
    termRef,
    noteLocalGrid,
  } = options
  const { term, fontFamily, fontSize } = setup

  term.open(container)
  if (term.textarea) {
    // Set explicitly: xterm's own defaults do not hold on every mobile browser
    // (autocorrect still fires), and a shell has no buffer for a correction to fix.
    term.textarea.setAttribute("autocomplete", "off")
    term.textarea.setAttribute("autocorrect", "off")
    term.textarea.setAttribute("autocapitalize", "off")
    term.textarea.setAttribute("spellcheck", "false")
    // Start unreachable by touch; registerPasteGuards in inputWiring.ts re-enables for mouse.
    term.textarea.style.pointerEvents = "none"
  }
  // Attach before fitAfterOpen so cell metrics are measured from the active renderer.
  setup.renderer = attachWebglRenderer(term, container)
  resize.fitAfterOpen()

  noteLocalGrid({ rows: term.rows, cols: term.cols })
  const localGridSubscription = term.onResize(({ rows, cols }) =>
    noteLocalGrid({ rows, cols }),
  )
  termRef.current = term
  loadTerminalFontsThenRefit(
    term,
    termRef,
    () => resize.refitForFonts(),
    fontSize,
    fontFamily,
  )
  return localGridSubscription
}

export function disposeTerminalSetup(setup: TerminalSetup): void {
  setup.disposeAgentNotifications()
  setup.disposeOsc8Gate.dispose()
  // Dispose the WebGL renderer explicitly before term.dispose() so its GPU
  // context is returned promptly under per-page WebGL context limits.
  setup.renderer?.dispose()
  setup.renderer = null
  setup.term.dispose()
}
