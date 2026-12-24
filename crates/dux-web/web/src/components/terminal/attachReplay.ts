// Reconnects drain and reset xterm before applying the generation-deduped replay.
// Live bytes stay ordered, and replay-generated focus reports are suppressed.
import type { Terminal } from "@xterm/xterm"

import {
  nextAppliedGeneration,
  shouldApplyReplay,
} from "@/lib/replayGeneration"
import { createSgrColonNormalizer } from "@/lib/sgrColonForm"

export type AttachReplayDeps = {
  term: Terminal
  /** The generation stamped on the replay that follows the most recent
   * `connected` frame, read at the instant the replay is applied. */
  replayGeneration: () => number | null
  /** Resize coordinator hooks; this machine decides which write carries the
   * first-frame resize callback. */
  needsFirstFrameResize: () => boolean
  firstFrameLanded: () => void
  /** Holds the pane's fits and resizes while output is held; let go once the
   * released bytes have parsed, so they land at the size they were drawn for. */
  holdResize?: (held: boolean) => void
  /** Bytes an output hold may queue before it ends itself. */
  holdCapBytes?: number
}

/** Why an output hold ended without a release: too much output, the
 * terminal's first connection, or a reconnection. */
export type OutputHoldEnd = "cap" | "connect" | "reconnect"

/** Pauses what one terminal shows: while held, incoming bytes queue in order
 * and resizes wait; a release writes the queue and lets the resizes go. */
export type OutputHold = {
  /** `settled` is called, while this hold lasts, once everything that arrived
   * before it is drawn, a reconnect's replay in flight included. */
  hold: (settled?: () => void) => void
  release: () => void
  held: () => boolean
  /** Registers the callback (last wins) told when the hold ended by itself,
   * after the queued bytes were written. */
  onEnded: (cb: (reason: OutputHoldEnd) => void) => void
}

/** The output a hold queues before it ends itself and writes it all. */
export const OUTPUT_HOLD_CAP_BYTES = 4 * 1024 * 1024

export type AttachReplay = {
  onBytes: (bytes: Uint8Array) => void
  /** Runs `run` now, or while output is held, once the bytes held before it
   * have parsed and before the ones held after it. A reconnect drops it. */
  inOrder: (run: () => void) => void
  /** Starts a new attach epoch on socket open, returning the epoch and
   * whether this is the initial open (only reconnects reset xterm). */
  noteOpen: () => { firstOpen: boolean; epoch: number }
  /** True while a replay chunk is being parsed, so `onData` can suppress
   * focus reports triggered by replay mode restores. */
  replayInFlight: () => boolean
  /** Clears the applied-generation high-water mark when the server run can no
   * longer be vouched for (see `lib/serverRun.ts`), since restarts reset the counter. */
  forgetAppliedGeneration: () => void
  /** Registers a callback (last wins) fired once per open after the replay
   * parses, including generation-deduped replays so the cover clears. */
  onReplayApplied: (cb: (epoch: number) => void) => void
  outputHold: OutputHold
  /** Ends an output hold at teardown, writing what it queued; resizes are not let go. */
  dispose: () => void
}

/** A held chunk, or a grid change that waits its turn among them. */
type Held = Uint8Array | (() => void)

export function createAttachReplay(deps: AttachReplayDeps): AttachReplay {
  const { term, replayGeneration, needsFirstFrameResize, firstFrameLanded } =
    deps
  const holdResize = deps.holdResize ?? (() => {})
  const holdCapBytes = deps.holdCapBytes ?? OUTPUT_HOLD_CAP_BYTES

  // Monotonic per-open epoch; async xterm write callbacks capture it and bail
  // if superseded, preventing stale drains from resetting a newer open.
  let epoch = 0
  let awaitingRepaint = false
  let repaintNeedsReset = false
  // Buffers incoming chunks while draining the prior connection before reset.
  let draining = false
  let heldChunks: Held[] = []
  // Run once the drain in flight has written what it held.
  let afterDrain: (() => void)[] = []

  let firstOpen = true
  // Deliberately persists across epochs: tracks what is already painted on xterm.
  let lastAppliedGen: number | null = null
  let replayWritesInFlight = 0
  let appliedCb: (epoch: number) => void = () => {}

  // Chunks queued by an output hold, already through the SGR normaliser, and
  // the grid changes between them.
  let outputHeld = false
  let outputQueue: Held[] = []
  let outputQueueBytes = 0
  // Counts holds, so a release's late callback cannot let go of a later hold's resizes.
  let holdCount = 0
  let disposed = false
  let holdEndedCb: (reason: OutputHoldEnd) => void = () => {}

  // Workaround for xterm.js misparsing colon true-colour SGR (`lib/sgrColonForm.ts`);
  // drop once xterm.js accepts `48:2:R:G:B`. All writes pass through this single seam.
  const sgr = createSgrColonNormalizer()

  let appliedEpoch: number | null = null
  const signalApplied = (forEpoch: number) => {
    if (forEpoch !== epoch) return
    if (appliedEpoch === forEpoch) return
    appliedEpoch = forEpoch
    appliedCb(forEpoch)
  }

  const writeChunk = (bytes: Uint8Array, forEpoch: number) => {
    if (needsFirstFrameResize()) {
      term.write(bytes, () => {
        if (forEpoch !== epoch) return
        firstFrameLanded()
      })
    } else {
      term.write(bytes)
    }
  }

  // Suppresses focus reports for this chunk's parse window; empty frames from a
  // quiet PTY still work because xterm fires the write callback for them.
  const writeReplayChunk = (bytes: Uint8Array, forEpoch: number) => {
    replayWritesInFlight++
    const done = () => {
      // Stale callbacks bail before decrementing so they cannot close the new epoch's window.
      if (forEpoch !== epoch) return
      replayWritesInFlight = Math.max(0, replayWritesInFlight - 1)
      signalApplied(forEpoch)
    }
    if (needsFirstFrameResize()) {
      term.write(bytes, () => {
        const live = forEpoch === epoch
        done()
        if (live) firstFrameLanded()
      })
    } else {
      term.write(bytes, done)
    }
  }

  // Runs a queued grid change once what was written before it has parsed.
  const writeInOrder = (run: () => void, forEpoch: number) => {
    term.write("", () => {
      if (forEpoch === epoch && !disposed) run()
    })
  }

  // Feeds one normalised chunk to the replay machine, which holds it behind a
  // reconnect's drain or applies it as the replay, else writes it.
  const deliver = (bytes: Held) => {
    const forEpoch = epoch
    if (draining) {
      heldChunks.push(bytes)
      return
    }
    if (typeof bytes === "function") {
      writeInOrder(bytes, forEpoch)
      return
    }
    if (awaitingRepaint) {
      awaitingRepaint = false
      const gen = replayGeneration()
      if (!shouldApplyReplay(gen, lastAppliedGen)) {
        // Duplicate replay still signals applied so the attaching cover clears.
        signalApplied(forEpoch)
        return
      }
      if (repaintNeedsReset) {
        draining = true
        heldChunks = [bytes]
        term.write("", () => {
          if (forEpoch !== epoch) return
          // Recorded only here: a drain superseded before this point drew
          // nothing, and the next open's replay of this generation must be drawn.
          lastAppliedGen = nextAppliedGeneration(gen, lastAppliedGen)
          term.reset()
          const chunks = heldChunks
          heldChunks = []
          draining = false
          // Only the initial replay chunk (index 0) needs focus-report suppression; later chunks are live output.
          chunks.forEach((c, i) => {
            if (typeof c === "function") writeInOrder(c, forEpoch)
            else if (i === 0) writeReplayChunk(c, forEpoch)
            else writeChunk(c, forEpoch)
          })
          const waiting = afterDrain
          afterDrain = []
          waiting.forEach((run) => run())
        })
      } else {
        lastAppliedGen = nextAppliedGeneration(gen, lastAppliedGen)
        writeReplayChunk(bytes, forEpoch)
      }
      return
    }
    writeChunk(bytes, forEpoch)
  }

  const flushOutputQueue = () => {
    const queued = outputQueue
    outputQueue = []
    outputQueueBytes = 0
    outputHeld = false
    queued.forEach(deliver)
  }

  const releaseHold = () => {
    if (!outputHeld) return
    flushOutputQueue()
    const released = holdCount
    term.write("", () => {
      if (released === holdCount && !disposed) holdResize(false)
    })
  }

  const endHold = (reason: OutputHoldEnd) => {
    releaseHold()
    holdEndedCb(reason)
  }

  const outputHold: OutputHold = {
    hold(settled) {
      if (!outputHeld) {
        outputHeld = true
        holdCount++
        holdResize(true)
      }
      if (!settled) return
      const forHold = holdCount
      const settle = () =>
        term.write("", () => {
          if (outputHeld && forHold === holdCount) settled()
        })
      if (draining) afterDrain.push(settle)
      else settle()
    },
    release: releaseHold,
    held: () => outputHeld,
    onEnded(cb) {
      holdEndedCb = cb
    },
  }

  return {
    replayInFlight: () => replayWritesInFlight > 0,
    forgetAppliedGeneration() {
      lastAppliedGen = null
    },
    onReplayApplied(cb) {
      appliedCb = cb
    },
    outputHold,
    dispose() {
      disposed = true
      if (outputHeld) flushOutputQueue()
    },
    noteOpen() {
      if (outputHeld) {
        // A stream still owed its replay drew none of what it held, and the
        // new replay replaces it; delivered, it would pass for that replay.
        if (awaitingRepaint) {
          outputQueue = []
          outputQueueBytes = 0
        }
        // The held bytes belong to the closing stream, so they land before its drain.
        endHold(firstOpen ? "connect" : "reconnect")
      }
      const wasFirst = firstOpen
      epoch++
      // Reset per-open state; superseded write callbacks will bail on the old epoch.
      awaitingRepaint = true
      draining = false
      heldChunks = []
      afterDrain = []
      // Drop any incomplete SGR sequence from the dead socket before the fresh replay.
      sgr.reset()
      replayWritesInFlight = 0
      appliedEpoch = null
      if (firstOpen) {
        firstOpen = false
        repaintNeedsReset = false
      } else {
        repaintNeedsReset = true
      }
      return { firstOpen: wasFirst, epoch }
    },
    inOrder(run) {
      if (outputHeld) outputQueue.push(run)
      else run()
    },
    onBytes(raw) {
      const bytes = sgr.push(raw)
      // Partial SGR frames buffered by the normaliser emit nothing so they do not
      // clear the cover or displace the replay; raw empty frames still pass for quiet PTYs.
      if (raw.length > 0 && bytes.length === 0) return
      if (outputHeld) {
        outputQueue.push(bytes)
        outputQueueBytes += bytes.length
        if (outputQueueBytes > holdCapBytes) endHold("cap")
        return
      }
      deliver(bytes)
    },
  }
}
