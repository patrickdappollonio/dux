import type { RefObject } from "react"
import type { Terminal } from "@xterm/xterm"

import type { Heartbeat } from "@/lib/heartbeat"
import type { PtySocket } from "@/lib/ptySocket"

import type { ConnectionIdentity, Disposable, TakeoverIntent } from "./channels"
import type { LinkPress } from "./linkPress"
import type { ResizeCoordinator } from "./resizeCoordinator"
import { retireConnectionIdentity } from "./socketCallbacks"
import { disposeTerminalSetup, type TerminalSetup } from "./terminalSetup"

type TerminalLifecycleCleanupOptions = {
  resize: ResizeCoordinator
  takeoverIntent: TakeoverIntent
  viewerRegridRef: RefObject<(() => void) | null>
  ownerRefitRef: RefObject<(() => void) | null>
  beat: Heartbeat
  beatRef: RefObject<Heartbeat | null>
  unregisterLifecycle: () => void
  unsubscribeRunProbe: () => void
  links: LinkPress
  dragSelect: Disposable
  inputWiring: Disposable
  touchWiring: Disposable
  noteVisibility: () => void
  localGridSubscription: Disposable
  connId: ConnectionIdentity
  pty: PtySocket
  ptyRef: RefObject<PtySocket | null>
  termRef: RefObject<Terminal | null>
  terminalSetup: TerminalSetup
}

export function disposeTerminalLifecycle(
  options: TerminalLifecycleCleanupOptions,
): void {
  const {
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
  } = options

  resize.dispose()
  takeoverIntent.clear()
  if (viewerRegridRef.current !== null) viewerRegridRef.current = null
  if (ownerRefitRef.current !== null) ownerRefitRef.current = null
  beat.stop()
  if (beatRef.current === beat) beatRef.current = null
  unregisterLifecycle()
  unsubscribeRunProbe()
  links.dispose()
  dragSelect.dispose()
  inputWiring.dispose()
  touchWiring.dispose()
  document.removeEventListener("visibilitychange", noteVisibility)
  localGridSubscription.dispose()
  retireConnectionIdentity(connId, pty)
  pty.dispose()
  if (ptyRef.current === pty) ptyRef.current = null
  termRef.current = null
  disposeTerminalSetup(terminalSetup)
}
