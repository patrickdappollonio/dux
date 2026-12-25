// Owns the terminal, PTY socket, and listeners for one streamed target; re-runs
// only on target change, so mutable inputs arrive through refs or channels.
import { resyncOnSignIn } from "./authResync"
import { useEffect, useRef, type RefObject } from "react"
import type { Terminal } from "@xterm/xterm"
import { FitAddon } from "@xterm/addon-fit"
import "@xterm/xterm/css/xterm.css"

import {
  PtySocket,
  agentPtyUrl,
  tabPtyUrl,
  terminalSocketUrl,
} from "@/lib/ptySocket"
import { slotTabTargetId } from "@/lib/agentTabs"
import { shouldSendViewed, visibleSinceAfterTransition } from "@/lib/viewedPing"
import { createHeartbeat, type Heartbeat } from "@/lib/heartbeat"
import { onServerRunUnconfirmed } from "@/lib/serverRun"
import { registerPageLifecycle } from "@/lib/pageLifecycle"
import { registerLayoutGestureHolder } from "@/lib/layoutGesture"
import type { ConnState } from "@/lib/types"
import type { TerminalOwnerRef } from "@/lib/store"
import { ownerSessionId } from "@/lib/terminalOwner"

import type { LiveSettings } from "./liveValues"
import type {
  ConnectionIdentity,
  ModifierLatch,
  OwnershipVerdict,
  TakeoverIntent,
} from "./channels"
import { isForeground, type HandshakeOwner } from "@/lib/ptyOwnership"
import { createResizeCoordinator } from "./resizeCoordinator"
import { createAttachReplay, type OutputHold } from "./attachReplay"
import { plainBounce } from "./plainBounce"
import { attachDragSelect } from "./dragSelect"
import { registerTerminalInputWiring } from "./inputWiring"
import { registerTerminalTouchWiring } from "./touchWiring"
import { createTerminalSetup, openTerminal } from "./terminalSetup"
import { registerTerminalSocketCallbacks } from "./socketCallbacks"
import { disposeTerminalLifecycle } from "./lifecycleCleanup"
import type { Grid } from "./viewerGrid"

// id is the focused tab id for an agent, or the terminal id for a terminal.
export type TerminalTarget =
  | { kind: "agent"; id: string; sessionId: string }
  | { kind: "terminal"; id: string; owner: TerminalOwnerRef }

export type TerminalLifecyclePorts = {
  hostRef: RefObject<HTMLDivElement | null>
  containerRef: RefObject<HTMLDivElement | null>
  termRef: RefObject<Terminal | null>
  ptyRef: RefObject<PtySocket | null>
  composeInputRef: RefObject<HTMLTextAreaElement | null>
  pointerTypeRef: RefObject<string>
  // Shared with the ownership-gain effect for attention-grace tracking.
  visibleSinceRef: RefObject<number | undefined>
  prevVisibleRef: RefObject<boolean | undefined>
  takeoverIntent: TakeoverIntent
  // Populated by this hook so the caller can re-apply the viewer grid.
  viewerRegridRef: RefObject<(() => void) | null>
  // Populated by this hook so the caller can refit through the coordinator.
  ownerRefitRef: RefObject<(() => void) | null>
  // Populated by the caller; ResizeObserver invokes it for faithful watchers.
  viewerRelayoutRef: RefObject<(() => void) | null>
  live: LiveSettings
  mods: ModifierLatch
  ownership: OwnershipVerdict
  connId: ConnectionIdentity
  notePtyConn: (state: ConnState) => void
  // ownerDevice arrives only on the connected handshake, not on pty.owner broadcasts.
  seedOwnershipFromConnected: (
    myConnId: string,
    owner: HandshakeOwner,
    ownerEpoch?: number,
    ownerDevice?: string,
  ) => void
  noteRemotePtyGrid: (
    grid: Grid | null,
    fromHandshake: boolean,
  ) => void
  noteLocalGrid: (grid: Grid) => void
  noteSocketOpen: () => void
  noteAttachEpoch: (epoch: number) => void
  // Fired once the replay for epoch is parsed, which clears the attaching cover.
  noteReplayApplied: (epoch: number) => void
  focusTypingSurface: () => void
  onClipboardPaste: (e: ClipboardEvent) => void
  armForcedTextPaste: () => void
  setReconnecting: (value: boolean) => void
  resetReplayWait: () => void
  // Drives heartbeat resync when ownership changes.
  isOwnerRendered: boolean
  readRowConfirmed: () => boolean
  // Populated by this hook; caller reports on-screen visibility transitions.
  onScreenChangeRef: RefObject<((onScreen: boolean) => void) | null>
  // Populated by this hook with the terminal's output hold while it is mounted.
  outputHoldRef?: RefObject<OutputHold | null>
}

export function useTerminalLifecycle(
  target: TerminalTarget,
  ports: TerminalLifecyclePorts,
): void {
  const { kind, id } = target
  const sessionId =
    target.kind === "agent" ? target.sessionId : ownerSessionId(target.owner)
  // Each tab dials its own URL so pin changes do not alter the target;
  // the placeholder slot uses the per-agent alias resolved by the server.
  const ptyUrl =
    target.kind === "agent"
      ? target.id === slotTabTargetId(target.sessionId)
        ? agentPtyUrl(target.sessionId)
        : tabPtyUrl(target.sessionId, target.id)
      : terminalSocketUrl(target.owner, target.id)

  const {
    hostRef,
    containerRef,
    termRef,
    ptyRef,
    composeInputRef,
    pointerTypeRef,
    visibleSinceRef,
    prevVisibleRef,
    takeoverIntent,
    viewerRegridRef,
    ownerRefitRef,
    viewerRelayoutRef,
    live,
    mods,
    ownership,
    connId,
    seedOwnershipFromConnected,
    noteRemotePtyGrid,
    noteLocalGrid,
    noteSocketOpen,
    noteAttachEpoch,
    noteReplayApplied,
    notePtyConn,
    focusTypingSurface,
    onClipboardPaste,
    armForcedTextPaste,
    setReconnecting,
    resetReplayWait,
    isOwnerRendered,
    readRowConfirmed,
    onScreenChangeRef,
    outputHoldRef,
  } = ports

  const beatRef = useRef<Heartbeat | null>(null)
  // Re-arm the heartbeat on ownership change so the old cadence does not linger.
  useEffect(() => {
    beatRef.current?.resync()
  }, [isOwnerRendered])

  useEffect(() => {
    const host = hostRef.current
    const container = containerRef.current
    if (!host || !container) return

    const terminalSetup = createTerminalSetup({ host, id, live, ownership })
    const { term, links, isMac } = terminalSetup
    // Opening the socket launches an unstarted tab; dormant tabs are not mounted.
    const pty = new PtySocket(ptyUrl)
    pty.onScreen = () => live.current.onScreen !== false
    ptyRef.current = pty
    const fit = new FitAddon()
    term.loadAddon(fit)
    // Read by the coordinator after each resize write to know if takeover was sent.
    let lastSendFlagged = false
    const resize = createResizeCoordinator({
      term,
      fit,
      // Consumes the take-over intent only on a confirmed write; a connecting or
      // closed socket discards frames silently and must not spend the claim.
      sendResize: (rows, cols) => {
        // Drop self-succession if the page went hidden after arming; hidden pages
        // stay watchers instead of claiming a free row.
        if (
          takeoverIntent.read() &&
          takeoverIntent.expectedOwner() !== undefined &&
          !isForeground()
        ) {
          takeoverIntent.clear()
          ownership.write(false)
          lastSendFlagged = false
          return false
        }
        const takeover = takeoverIntent.read()
        // Self-succession names the ghost to displace; a pressed take-over leaves
        // it unset so it can take from any driver.
        const sent = takeover
          ? pty.sendResize(rows, cols, true, takeoverIntent.expectedOwner())
          : pty.sendResize(rows, cols)
        if (sent && takeover) takeoverIntent.clear()
        // Flagged claims are booked only when echoed back, since the server can refuse them.
        lastSendFlagged = sent && takeover
        return sent
      },
      lastSendWasFlagged: () => lastSendFlagged,
      isOwner: () => ownership.read(),
      onViewerLayout: () => viewerRelayoutRef.current?.(),
      onScreen: () => live.current.onScreen !== false,
      // An armed claim lets an off-screen self-succession send its resize.
      rowConfirmed: () => readRowConfirmed() || takeoverIntent.read(),
    })
    viewerRegridRef.current = () => resize.applyViewerGrid()
    ownerRefitRef.current = () => resize.refitForFonts()
    const localGridSubscription = openTerminal({
      setup: terminalSetup,
      container,
      resize,
      termRef,
      noteLocalGrid,
    })

    const inputWiring = registerTerminalInputWiring({
      term,
      pty,
      container,
      isMac,
      live,
      mods,
      ownership,
      pointerTypeRef,
      replayInFlight: () => attach.replayInFlight(),
      focusTypingSurface,
      onClipboardPaste,
      armForcedTextPaste,
    })

    links.attach(container)
    const dragSelect = attachDragSelect({
      term,
      container,
      links,
      isMac,
      enabled: () => live.current.dragSelectsText,
      pointerType: () => pointerTypeRef.current,
    })

    const touchWiring = registerTerminalTouchWiring({
      term,
      host,
      container,
      composeInputRef,
      live,
      ownership,
      resize,
      links,
    })

    // Observes host, not container: viewer overflow pins container's pixel size,
    // so observing container would prevent leaving pan mode on window resize.
    resize.start(host)
    const attach = createAttachReplay({
      term,
      replayGeneration: () => pty.replayGeneration,
      needsFirstFrameResize: resize.needsFirstFrameResize,
      firstFrameLanded: resize.firstFrameLanded,
      holdResize: (held) => {
        resize.setHolding(held, "select")
        if (!held) resize.flushHeld()
      },
    })
    if (outputHoldRef) outputHoldRef.current = attach.outputHold
    pty.onBytes((bytes) => attach.onBytes(bytes))
    // An unconfirmed run retires the replay high-water mark because replay
    // generation counters restart with the server process.
    const unsubscribeRunProbe = onServerRunUnconfirmed(() => {
      attach.forgetAppliedGeneration()
    })
    attach.onReplayApplied((epoch) => noteReplayApplied(epoch))
    // Single periodic client frame combining viewed status and an app-level beat;
    // server pings are send-only and cannot detect half-open sockets.
    const beat = createHeartbeat({
      send: (n, viewed) => pty.sendBeat(n, viewed),
      isOwner: () => ownership.read(),
      viewed: () =>
        shouldSendViewed({
          isOwner: ownership.read(),
          visible: document.visibilityState === "visible",
          onScreen: live.current.onScreen !== false,
          now: Date.now(),
          visibleSince: visibleSinceRef.current,
          graceMs: live.current.attentionGraceMs,
        }),
      onStalled: () => pty.dropForRetry(),
    })
    beatRef.current = beat
    // Report visibility immediately instead of waiting for the next heartbeat.
    onScreenChangeRef.current = (onScreen) => {
      if (onScreen) {
        pty.sendShown()
        resize.resyncToForeground()
      } else {
        pty.sendUnviewed()
      }
      beat.resync()
    }
    registerTerminalSocketCallbacks({
      pty,
      kind,
      id,
      sessionId,
      live,
      connId,
      resize,
      attach,
      beat,
      seedOwnershipFromConnected,
      noteRemotePtyGrid,
      noteSocketOpen,
      noteAttachEpoch,
      notePtyConn,
      setReconnecting,
      resetReplayWait,
    })

    // Closes on pagehide so the server does not keep a phantom owner;
    // pageshow/resume reopen plain, and freeze parks the socket.
    const unregisterLifecycle = registerPageLifecycle(pty)

    plainBounce(pty, takeoverIntent)
    beat.start()

    const noteVisibility = () => {
      const nowVisible = document.visibilityState === "visible"
      const returning = nowVisible && !prevVisibleRef.current
      visibleSinceRef.current = visibleSinceAfterTransition(
        prevVisibleRef.current,
        nowVisible,
        visibleSinceRef.current,
        Date.now(),
      )
      prevVisibleRef.current = nowVisible
      // If the socket opened while hidden, onOpen skipped sending a resize claim;
      // re-assert once the tab returns to the foreground.
      if (returning && pty.isOpen && !resize.sizeSentSinceOpen()) {
        resize.resyncToForeground()
      }
    }
    document.addEventListener("visibilitychange", noteVisibility)

    // Re-assert size after sign-in, since resizes sent while signed out were refused.
    const stopAuthResync = resyncOnSignIn({
      isOpen: () => pty.isOpen,
      resync: () => resize.resyncToForeground(),
    })

    // Hold fits during animated layout gestures so they coalesce into one resize on settle.
    const unregisterLayoutGesture = registerLayoutGestureHolder({
      hold: () => resize.setHolding(true, "layout"),
      release: () => {
        resize.setHolding(false, "layout")
        resize.flushHeld()
      },
    })

    return () => {
      if (onScreenChangeRef.current !== null) onScreenChangeRef.current = null
      stopAuthResync()
      unregisterLayoutGesture()
      attach.dispose()
      if (outputHoldRef?.current === attach.outputHold) {
        outputHoldRef.current = null
      }
      disposeTerminalLifecycle({
        resize,
        takeoverIntent,
        viewerRegridRef,
        ownerRefitRef,
        beat,
        beatRef,
        unregisterLifecycle,
        unsubscribeRunProbe,
        links,
        dragSelect,
        inputWiring,
        touchWiring,
        noteVisibility,
        localGridSubscription,
        connId,
        pty,
        ptyRef,
        termRef,
        terminalSetup,
      })
    }
    // Re-runs only on target change; other inputs arrive via stable refs and channels.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [kind, id, sessionId, ptyUrl])
}
