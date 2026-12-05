// The cover remains until the current attach replay is applied. A visible-time
// replay timeout becomes an explicit reconnect affordance rather than a blank pane.
import { assertNever } from "./assertNever"
import type { ConnState } from "./types"

export type AttachCoverInputs = {
  socket: ConnState
  // Replay for the current attach epoch (not a superseded one) has been written and parsed.
  replayApplied: boolean
  // PTY has produced output at least once.
  everReady: boolean
  // App-wide events socket is down (OfflineOverlay owns the reconnect UI).
  offline: boolean
  // Visible-time replay wait expired since this open; false when configured to zero.
  waitExpired: boolean
  isOwner: boolean
  // Server has not yet reported ownership; show attaching rather than the take-over card.
  verdictPending?: boolean
  // Grace window after socket failure while a clean exit or tab handoff may close this pane.
  handoffGrace: boolean
  // True until a replay has been applied on this mount (distinguishes "attaching" from "reconnecting").
  firstAttach: boolean
}

export type AttachCover =
  | { kind: "none" }
  | { kind: "spinner"; wording: "starting" | "attaching" | "reconnecting" }
  // Reconnect panel: "lost" after terminal socket close; "no-screen" on an open socket that timed out.
  | { kind: "box"; reason: "lost" | "no-screen" }
  // Full-pane take-over card when another device (or nobody) drives this PTY.
  | { kind: "card" }

export function attachCover(input: AttachCoverInputs): AttachCover {
  // Hold the existing frame during handoffGrace so a cleanly exiting tab does not flash a fault box.
  if (input.socket === "failed" && input.handoffGrace) return { kind: "none" }
  // A permanently failed socket outranks the take-over card unless the offline overlay owns the signal.
  if (input.socket === "failed" && !input.offline) {
    return { kind: "box", reason: "lost" }
  }
  if (!input.isOwner && !input.verdictPending) return { kind: "card" }
  // Cover while reconnecting even if a stale frame remains on xterm.
  if (!input.replayApplied || input.socket !== "open") {
    // Suppress the box while offline (OfflineOverlay owns retry) and while closed
    // (the replay clock keeps running across drops, and "no-screen" requires an open socket).
    if (
      input.socket === "open" &&
      input.waitExpired &&
      !input.offline &&
      !input.replayApplied
    ) {
      return { kind: "box", reason: "no-screen" }
    }
    if (input.firstAttach) {
      return { kind: "spinner", wording: input.everReady ? "attaching" : "starting" }
    }
    return { kind: "spinner", wording: "reconnecting" }
  }
  if (!input.everReady) return { kind: "spinner", wording: "starting" }
  if (input.verdictPending) return { kind: "spinner", wording: "attaching" }
  return { kind: "none" }
}

// True for opaque full-pane covers (hides the theater pill and restores phone chrome);
// spinners return false so brief reconnects do not flicker chrome.
export function coverOwnsThePane(cover: Pick<AttachCover, "kind">): boolean {
  switch (cover.kind) {
    case "card":
    case "box":
      return true
    case "spinner":
    case "none":
      return false
    default:
      return assertNever(cover.kind)
  }
}
