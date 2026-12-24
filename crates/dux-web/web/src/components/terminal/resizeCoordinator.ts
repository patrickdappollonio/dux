// Owner mode coordinates debounced xterm fits with PTY resizes; viewer mode only
// adopts the driver's grid. Gesture holds suspend the fit/send pair together.
import type { Terminal } from "@xterm/xterm"
import type { FitAddon } from "@xterm/addon-fit"

import { firstFrameResizePlan } from "@/lib/firstFrameResize"

import { RESIZE_SEND_DEBOUNCE_MS } from "./constants"
import type { Grid } from "./viewerGrid"

// Fallback delay after open or handshake when a session emits no first frame.
const INITIAL_RESIZE_FALLBACK_MS = 250

/// The gap between the two halves of the first-open jiggle.
const JIGGLE_STEP_MS = 60

/// The settle window before a foreground return re-asserts the size.
const FOREGROUND_RESYNC_MS = 150

/// Who holds fits and sends; each holder lets go only of its own hold.
/// "select" is the output hold's: while it holds, a grid adopted from the
/// driver waits too, since the held bytes were drawn for the grid before it.
export type ResizeHolder = "touch" | "layout" | "select"

export type ResizeCoordinatorDeps = {
  term: Terminal
  fit: FitAddon
  // Returns whether the resize frame actually reached an open socket; drives send dedupe.
  sendResize: (rows: number, cols: number) => boolean
  // Live ownership verdict; resize frames act as claims server-side.
  isOwner: () => boolean
  // Read immediately after a true sendResize; flagged take-over frames may be
  // refused server-side, so their geometry is not booked until reported back.
  lastSendWasFlagged?: () => boolean
  // Called from the ResizeObserver in viewer mode to recompute font shrink.
  onViewerLayout: () => void
  // Defaults to true; an off-screen pane never makes the first claim of a row.
  onScreen?: () => boolean
  // Defaults to true; off-screen panes render as watchers until the row is confirmed.
  rowConfirmed?: () => boolean
}

export type ResizeCoordinator = {
  // Initial fit right after term.open(), before fonts load or observers attach.
  fitAfterOpen: () => void
  // Starts ResizeObserver and xterm resize wiring. Callers must pass the pane host,
  // not xterm's container, which viewer overflow pins to a fixed pixel size.
  start: (observed: Element) => void
  // Resets open-scoped holds and arms the no-first-frame fallback; firstOpen
  // selects the jiggle plan when the replay leaves the alternate screen up.
  noteOpen: (firstOpen: boolean) => void
  // True while the next PTY chunk should carry the firstFrameLanded write callback.
  needsFirstFrameResize: () => boolean
  /// The first PTY frame after a (re)open has fully parsed: fit and notify.
  firstFrameLanded: () => void
  // Re-sends the current size past dedupe after xterm drains its write queue,
  // in case another client resized the shared PTY while this tab was hidden.
  resyncToForeground: () => void
  // True once any resize frame has been written to the socket since noteOpen.
  sizeSentSinceOpen: () => boolean
  // While any holder holds, fit/send are suspended; flushHeld releases them once
  // the last holder has let go, and does nothing before.
  setHolding: (holding: boolean, holder: ResizeHolder) => void
  flushHeld: () => void
  sendOwned: (rows: number, cols: number) => boolean
  // Refits in owner mode or recomputes viewer shrink after bundled fonts load.
  refitForFonts: () => void
  // Records the PTY's reported grid (null leaves the previous grid standing) and
  // adopts it on handshake (for replay parsing) or whenever in viewer mode. The
  // caller delivers it in stream order, so it is adopted even while output is held.
  noteRemoteGrid: (
    grid: Grid | null,
    fromHandshake?: boolean,
  ) => void
  // Idempotently applies the last recorded remote grid; no-op outside viewer
  // mode, and waits for flushHeld while output is held.
  applyViewerGrid: () => void
  dispose: () => void
}

export function createResizeCoordinator(
  deps: ResizeCoordinatorDeps,
): ResizeCoordinator {
  const { term, fit, sendResize, onViewerLayout } = deps
  const lastSendWasFlagged = deps.lastSendWasFlagged ?? (() => false)
  const onScreen = deps.onScreen ?? (() => true)
  const rowConfirmed = deps.rowConfirmed ?? (() => true)

  // An off-screen pane stays a watcher until this page is confirmed as the row's driver.
  const isOwner = () => deps.isOwner() && (onScreen() || rowConfirmed())

  const viewerMode = () => !isOwner()

  let lastRows = 0
  let lastCols = 0
  let fitFrame = 0
  let sendTimer: ReturnType<typeof setTimeout> | undefined
  let resyncTimer: ReturnType<typeof setTimeout> | undefined
  let jiggleTimer: ReturnType<typeof setTimeout> | undefined
  let initialResizeFallback: ReturnType<typeof setTimeout> | undefined
  let resizeSub: { dispose: () => void } | null = null
  let ro: ResizeObserver | null = null

  // Holding SIGWINCH and local refits during touch scrolls prevents a resize
  // from corrupting mouse-tracking alt-screen pagers with duplicated rows.
  let resizeHeldByGesture = false
  // xterm refits also reset the scrolling region, so refits are held with SIGWINCH.
  let fitHeldByGesture = false
  let fitHeldByDebounce = false
  // True while a debounced send holds local fits; cleared only when sendSize runs.
  let debouncePending = false
  let heldResizeSend: (() => void) | null = null
  const holders = new Set<ResizeHolder>()
  const holding = () => holders.size > 0
  // A font refit and a viewer-grid adoption asked for during a hold, run at flushHeld.
  let fontRefitHeld = false
  let viewerGridHeld = false
  let sizeSentSinceOpen = false
  // Recorded in both modes so a demotion can adopt the PTY grid immediately.
  let remoteGrid: Grid | null = null
  // Blocks local refits between a handshake grid adoption and its replay parse
  // so mount observers and font loads cannot overwrite the grid mid-replay.
  let holdingAdoptedGrid = false
  // Guards fallback timers against releasing a newer open's adopted-grid hold.
  let openEpoch = 0
  // Distinct from initialResizeDone, which the fallback timer sets without a replay.
  let replayParsed = false

  // Skips local fits in viewer mode and during replay holds; evenAsViewer lets
  // font loads fit a watcher before the server has reported any remote grid.
  const runFit = (opts?: { evenAsViewer?: boolean }) => {
    if (!opts?.evenAsViewer && viewerMode()) return
    if (holdingAdoptedGrid) return
    fit.fit()
  }

  const hasRemoteGrid = () =>
    !!remoteGrid && remoteGrid.rows > 0 && remoteGrid.cols > 0

  // Books the adopted size before term.resize so xterm's resulting onResize
  // dedupes out instead of echoing the child's own size back as a SIGWINCH.
  const adoptRemoteGrid = () => {
    const grid = remoteGrid
    if (!grid) return
    if (grid.rows <= 0 || grid.cols <= 0) return
    lastRows = grid.rows
    lastCols = grid.cols
    if (term.rows === grid.rows && term.cols === grid.cols) return
    term.resize(grid.cols, grid.rows)
  }

  const adoptViewerGrid = () => {
    if (!viewerMode()) return
    adoptRemoteGrid()
  }

  const applyViewerGrid = () => {
    if (holders.has("select")) {
      viewerGridHeld = true
      return
    }
    adoptViewerGrid()
  }

  const refitForFonts = () => {
    if (holding()) {
      fontRefitHeld = true
      return
    }
    if (viewerMode()) {
      onViewerLayout()
      // Before the server reports a grid, fit locally for the new font metrics without sending.
      if (!hasRemoteGrid()) runFit({ evenAsViewer: true })
      return
    }
    runFit()
  }

  // Updates dedupe state only after a confirmed write; flagged take-over frames
  // skip booking until noteRemoteGrid confirms the server applied them.
  const sendOwned = (rows: number, cols: number): boolean => {
    if (!isOwner()) return false
    if (!sendResize(rows, cols)) return false
    // Recorded before the flagged early return: a take-over resize still asked the size.
    sizeSentSinceOpen = true
    if (lastSendWasFlagged()) return true
    lastRows = rows
    lastCols = cols
    return true
  }

  const sendSize = () => {
    debouncePending = false
    // Hand any parked debounce fit over to the hold so the pair stays atomic.
    if (holding()) {
      resizeHeldByGesture = true
      if (fitHeldByDebounce) {
        fitHeldByDebounce = false
        fitHeldByGesture = true
      }
      return
    }
    if (fitHeldByDebounce) {
      fitHeldByDebounce = false
      runFit()
    }
    if (term.rows !== lastRows || term.cols !== lastCols) {
      sendOwned(term.rows, term.cols)
    }
  }

  const armDebounce = () => {
    clearTimeout(sendTimer)
    debouncePending = true
    sendTimer = setTimeout(sendSize, RESIZE_SEND_DEBOUNCE_MS)
  }

  const fitOrHold = () => {
    if (holding()) {
      fitHeldByGesture = true
      return
    }
    if (debouncePending) {
      fitHeldByDebounce = true
      return
    }
    runFit()
  }

  const fitAndSend = (send: () => void) => {
    if (holding()) {
      fitHeldByGesture = true
      // First-wins so a later plain resize cannot overwrite a parked first-open jiggle.
      heldResizeSend = heldResizeSend ?? send
      return
    }
    // Satisfies any parked debounce fit so the settle does not fit a second time.
    fitHeldByDebounce = false
    runFit()
    send()
  }

  // Defer the initial resize until the replay snapshot parses, or resizing
  // mid-paint misplaces the cursor and bottom-anchored prompt.
  let initialResizeDone = false
  // Defaults to true so the first open still jiggles if the fallback timer beats noteOpen.
  let firstFrameIsFirstOpen = true

  const runFirstFrameResize = () => {
    // Clear the adopted-grid hold before the guard so repeat calls still release it.
    holdingAdoptedGrid = false
    if (initialResizeDone) return
    initialResizeDone = true
    fitAndSend(() => {
      const onAlternateScreen = term.buffer.active.type === "alternate"
      if (
        firstFrameResizePlan(firstFrameIsFirstOpen, onAlternateScreen) ===
        "jiggle"
      ) {
        // First open over the alternate screen only. A same-size resize is a
        // kernel no-op, so when the PTY already matches this viewport the agent
        // never repaints and the initial snapshot stays on screen with the
        // cursor and input box misplaced. Nudging the width down one column and
        // back makes two real winsize changes, so the kernel raises SIGWINCH
        // and the agent redraws at the correct size.
        //
        // One jiggle per open: a slow handshake can re-owe the first-frame
        // resize after the fallback has run (see `noteRemoteGrid`), and a pass
        // after the jiggle is a plain resize.
        firstFrameIsFirstOpen = false
        sendOwned(term.rows, Math.max(1, term.cols - 1))
        jiggleTimer = setTimeout(() => {
          // Route through fitAndSend so a gesture started during the jiggle holds this SIGWINCH.
          fitAndSend(() => sendOwned(term.rows, term.cols))
        }, JIGGLE_STEP_MS)
      } else {
        // Plain resize on a reconnect or over the main screen: asserts ownership,
        // and signals the child only when the size really changed.
        sendOwned(term.rows, term.cols)
      }
    })
  }

  const firstFrameLanded = () => {
    replayParsed = true
    clearTimeout(initialResizeFallback)
    runFirstFrameResize()
  }

  const armInitialFallback = () => {
    clearTimeout(initialResizeFallback)
    const forEpoch = openEpoch
    initialResizeFallback = setTimeout(() => {
      if (forEpoch !== openEpoch) return
      runFirstFrameResize()
    }, INITIAL_RESIZE_FALLBACK_MS)
  }

  return {
    fitAfterOpen() {
      if (holding()) {
        fitHeldByGesture = true
        return
      }
      runFit()
    },
    start(observed) {
      // Drive PTY resizes from term.onResize rather than ResizeObserver alone:
      // late font loads change cell metrics and re-grid without resizing the box.
      resizeSub = term.onResize(() => armDebounce())
      // Seed dedupe before observe() so the initial ResizeObserver callback does not race the first-frame resize.
      runFit()
      lastRows = term.rows
      lastCols = term.cols
      ro = new ResizeObserver(() => {
        cancelAnimationFrame(fitFrame)
        if (viewerMode()) {
          fitFrame = requestAnimationFrame(() => onViewerLayout())
          return
        }
        fitFrame = requestAnimationFrame(() => fitOrHold())
        armDebounce()
      })
      ro.observe(observed)
    },
    noteOpen(firstOpen) {
      openEpoch++
      initialResizeDone = false
      sizeSentSinceOpen = false
      holdingAdoptedGrid = false
      replayParsed = false
      armInitialFallback()
      firstFrameIsFirstOpen = firstOpen
    },
    needsFirstFrameResize: () => !initialResizeDone,
    firstFrameLanded,
    resyncToForeground() {
      // Debounced and gated on xterm draining its write queue, because a
      // foreground return can coincide with the replay still streaming and
      // resizing mid-replay corrupts the scroll position. The send is forced
      // rather than routed through the deduped `sendSize`: another client may
      // have set the PTY's current size, so the cached record would wrongly
      // suppress the re-assert, and a same-size resize is a kernel no-op.
      clearTimeout(resyncTimer)
      resyncTimer = setTimeout(() => {
        term.write("", () => {
          fitAndSend(() => sendOwned(term.rows, term.cols))
        })
      }, FOREGROUND_RESYNC_MS)
    },
    sizeSentSinceOpen: () => sizeSentSinceOpen,
    setHolding(next, holder) {
      if (next) holders.add(holder)
      else holders.delete(holder)
    },
    flushHeld() {
      if (holding()) return
      const pendingSend = heldResizeSend
      heldResizeSend = null
      if (viewerGridHeld) {
        viewerGridHeld = false
        adoptViewerGrid()
      }
      // An owner's font refit is a fit, so it joins the one below.
      const refitFonts = fontRefitHeld
      fontRefitHeld = false
      if (refitFonts && !viewerMode()) fitHeldByGesture = true
      else if (refitFonts) refitForFonts()
      // Clear both fit flags so the pending debounce settle does not fit a second time.
      if (fitHeldByGesture || fitHeldByDebounce) {
        fitHeldByGesture = false
        fitHeldByDebounce = false
        runFit()
      }
      pendingSend?.()
      if (resizeHeldByGesture) {
        resizeHeldByGesture = false
        armDebounce()
      }
    },
    sendOwned,
    refitForFonts,
    noteRemoteGrid(grid, fromHandshake) {
      if (grid) remoteGrid = grid
      // Update owner dedupe to the server-reported grid (confirms flagged take-over resizes).
      if (grid && isOwner()) {
        lastRows = grid.rows
        lastCols = grid.cols
      }
      // Handshakes precede a replay drawn for the PTY's grid, so even owners adopt
      // it temporarily; later size events are echoes and only viewers adopt them.
      if (fromHandshake && grid) {
        adoptRemoteGrid()
        // Hold local fits only while a replay is still unparsed; if the fallback timer
        // beat a slow handshake, re-arm the first-frame resize and restart its clock.
        if (!replayParsed) {
          holdingAdoptedGrid = true
          initialResizeDone = false
          armInitialFallback()
        }
      } else {
        adoptViewerGrid()
      }
    },
    applyViewerGrid,
    dispose() {
      cancelAnimationFrame(fitFrame)
      resizeSub?.dispose()
      resizeSub = null
      clearTimeout(sendTimer)
      clearTimeout(resyncTimer)
      clearTimeout(jiggleTimer)
      clearTimeout(initialResizeFallback)
      ro?.disconnect()
      ro = null
    },
  }
}
