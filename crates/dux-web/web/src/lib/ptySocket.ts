// Dedicated WebSocket to one PTY (provider tab or companion terminal).
// Wire protocol matches `handle_pty_socket` in `crates/dux-web/src/server.rs`.

import { assertNever } from "./assertNever"
import { wsUrl } from "./apiBase"
import { authPaused } from "./authGate"
import { browserId } from "./browserId"
import { pageSeatId } from "./pageSeat"
import { awaitingConnectionId, getConnectionId, onConnectionIdSettled } from "./connection"
import { ReconnectingSocket } from "./reconnectingSocket"
import { ptyGridInBounds } from "./ptyGrid"
import { appSocketGivenUp } from "./appSocketGiveUp"
import { onServerValidated, serverValidated } from "./serverValidated"
import type { TerminalOwnerRef } from "./terminalOwner"

// Close code when the provider cannot be attached to; suppresses auto-retry.
// Mirrors `PROVIDER_GONE_CLOSE_CODE` in `crates/dux-web/src/server.rs`.
export const PROVIDER_UNAVAILABLE_CLOSE = 4001


// Agent slot-tab PTY URL, aliased server-side to the agent's slot tab.
// Connecting launches or resumes the provider.
export function agentPtyUrl(sessionId: string): string {
  return wsUrl(`/ws/sessions/${encodeURIComponent(
    sessionId,
  )}/pty`)
}

// A companion terminal's PTY socket URL, nested under its owning session so the
// server can enforce that the terminal belongs to that session.
export function terminalPtyUrl(sessionId: string, terminalId: string): string {
  return wsUrl(`/ws/sessions/${encodeURIComponent(
    sessionId,
  )}/terminals/${encodeURIComponent(terminalId)}/pty`)
}

// A project terminal's PTY socket URL, nested under its owning project so the
// server can enforce that the terminal belongs to that project.
export function projectTerminalPtyUrl(
  projectId: string,
  terminalId: string,
): string {
  return wsUrl(`/ws/projects/${encodeURIComponent(
    projectId,
  )}/terminals/${encodeURIComponent(terminalId)}/pty`)
}

// Standalone terminal PTY URL; the server still refuses owned terminals here.
export function standaloneTerminalPtyUrl(terminalId: string): string {
  return wsUrl(`/ws/terminals/${encodeURIComponent(
    terminalId,
  )}/pty`)
}

export function terminalSocketUrl(
  owner: TerminalOwnerRef,
  terminalId: string,
): string {
  switch (owner.kind) {
    case "session":
      return terminalPtyUrl(owner.sessionId, terminalId)
    case "project":
      return projectTerminalPtyUrl(owner.projectId, terminalId)
    case "standalone":
      return standaloneTerminalPtyUrl(terminalId)
    default:
      return assertNever(owner)
  }
}

// Stable PTY URL for any agent tab, including the slot tab.
// Connecting launches or resumes a dormant tab's provider.
export function tabPtyUrl(sessionId: string, tabId: string): string {
  return wsUrl(`/ws/sessions/${encodeURIComponent(
    sessionId,
  )}/tabs/${encodeURIComponent(tabId)}/pty`)
}

interface PtyControlFrame {
  event?: string
  n?: number
  id?: string
  gen?: number
  owner?: string | null
  owner_epoch?: number
  owner_device?: string
  rows?: number | null
  cols?: number | null
  seq?: number
  grid_seq?: number
}

// A partial grid is unusable because its comparison would be against a size
// the server never reported.
function readGrid(frame: PtyControlFrame): { rows: number; cols: number } | null {
  return typeof frame.rows === "number" && typeof frame.cols === "number"
    ? { rows: frame.rows, cols: frame.cols }
    : null
}

export class PtySocket extends ReconnectingSocket {
  private readonly unsubscribeGate: () => void

  constructor(url: string) {
    // No per-PTY give-up budget: the events socket surfaces server-down, and
    // `canRetry` holds retries while it is stopped.
    super(url, {
      parkWhileHidden: true,
      canRetry: () =>
        serverValidated() && !appSocketGivenUp() && !awaitingConnectionId(),
      attemptBudget: () => 0,
    })
    // The gate pushes as well as blocking: a retry held by it re-arms at whatever
    // delay it had reached, and the gate opening is the moment to try.
    const unsubscribeValidated = onServerValidated(() => {
      this.resumeNow()
    })
    // The tab's events id arriving (or the wait for it running out) is the
    // other moment a held open can go.
    const unsubscribeId = onConnectionIdSettled(() => {
      this.resumeNow()
    })
    this.unsubscribeGate = () => {
      unsubscribeValidated()
      unsubscribeId()
    }
  }

  // Without an events id, the socket opens standalone and `browser` still
  // attributes it to this browser.
  protected override openUrl(): string {
    const params: string[] = []
    const events = getConnectionId()
    if (events !== null) params.push(`events=${encodeURIComponent(events)}`)
    params.push(`browser=${encodeURIComponent(browserId())}`)
    params.push(`page=${pageSeatId()}`)
    // Read at each open, so a reconnect names the pane's visibility as it is
    // then rather than as it was at mount.
    if (!this.onScreen()) params.push("viewed=0")
    const separator = this.url.includes("?") ? "&" : "?"
    return `${this.url}${separator}${params.join("&")}`
  }

  // Lifecycle closes (`pagehide`) keep gate subscriptions so a gate opening
  // can resume the socket; only `dispose()` retires them.
  override dispose(): void {
    this.unsubscribeGate()
    super.dispose()
  }

  /// Whether the pane this socket feeds is on screen, read at every open. A
  /// pane kept mounted off screen is not looking at its tab.
  onScreen: () => boolean = () => true

  private bytesCb: (bytes: Uint8Array) => void = () => {}
  // Server-assigned id from the latest `connected` frame (fresh per open).
  private connId: string | null = null

  // Scrollback generation from the latest `connected` frame; lets the pane
  // drop duplicate replays.
  private replayGen: number | null = null

  // Owner from the latest `connected` frame: connection id, `null` (unowned),
  // or `undefined` when the server omits the field.
  private connectedOwner: string | null | undefined = undefined

  // Ownership epoch from `connected` (`owner_epoch`), shared with `pty.owner`
  // events so out-of-order handshake snapshots do not overwrite newer state.
  private connectedOwnerEpoch: number | undefined = undefined

  // Raw `User-Agent` of the owner from `connected` (`owner_device`), or
  // `undefined` when unowned or omitted.
  private connectedOwnerDevice: string | undefined = undefined

  // Last wire-reported PTY grid (`connected` or `size`); `null` means unknown,
  // not matching the local size.
  private ptyGrid: { rows: number; cols: number } | null = null

  // Highest grid seq applied (`grid_seq` or `size.seq`) to drop out-of-order
  // size frames; `null` disables filtering when the server omits seqs.
  private lastGridSeq: number | null = null

  // Fired on each `connected` frame with this socket's id and the server's
  // ownership snapshot (id, owner, epoch, device).
  onConnected: (
    id: string,
    owner: string | null | undefined,
    ownerEpoch: number | undefined,
    ownerDevice: string | undefined,
  ) => void = () => {}

  // Fired when a wire frame reports the PTY grid (`null` if absent);
  // `fromHandshake` distinguishes initial attach from later resizes.
  onPtyGrid: (
    grid: { rows: number; cols: number } | null,
    fromHandshake: boolean,
  ) => void = () => {}

  // Fired with the echoed sequence number from a server `beat` frame.
  onBeat: (n: number) => void = () => {}

  // Consulted on unexpected close before reconnecting; return `false` when the
  // route is permanently gone (WebSocket closes carry no HTTP status).
  shouldRetry: () => boolean = () => true

  // Fired once, in place of scheduling a reconnect, the first time `shouldRetry()`
  // says the route is gone. The consumer decides what the UI does next.
  onGone: () => void = () => {}

  // Register the raw-bytes consumer (xterm `term.write`). Last registration wins.
  onBytes(cb: (bytes: Uint8Array) => void): void {
    this.bytesCb = cb
  }

  // This socket's current connection id, or null before the `connected` frame.
  get connectionId(): string | null {
    return this.connId
  }

  // The generation of the scrollback replay that immediately follows the current
  // `connected` frame, or null before that frame and when none was sent.
  get replayGeneration(): number | null {
    return this.replayGen
  }

  // The pty's owner as of the most recent `connected` frame; see the field.
  get handshakeOwner(): string | null | undefined {
    return this.connectedOwner
  }

  // The PTY's grid as last reported by the wire, or null when nothing has
  // reported one; see the field.
  get grid(): { rows: number; cols: number } | null {
    return this.ptyGrid
  }

  protected configureSocket(ws: WebSocket): void {
    ws.binaryType = "arraybuffer"
  }

  // Incremented on each open so callers targeting the same connection compare
  // this serial instead of the reused `PtySocket` instance.
  private opens = 0
  get openSerial(): number {
    return this.opens
  }

  protected onSocketOpen(): void {
    this.opens += 1
  }

  protected handleMessage(event: MessageEvent): void {
    if (event.data instanceof ArrayBuffer) {
      this.bytesCb(new Uint8Array(event.data))
      return
    }
    if (typeof event.data !== "string") return

    try {
      this.handleControlFrame(JSON.parse(event.data) as PtyControlFrame)
    } catch {
      // A malformed control frame is not fatal to the byte stream.
    }
  }

  private handleControlFrame(frame: PtyControlFrame): void {
    if (frame.event === "beat") {
      if (typeof frame.n === "number") this.onBeat(frame.n)
      return
    }
    if (frame.event === "size") {
      this.handleSizeFrame(frame)
      return
    }
    if (frame.event === "connected" && typeof frame.id === "string") {
      this.handleConnectedFrame(frame, frame.id)
    }
  }

  private handleSizeFrame(frame: PtyControlFrame): void {
    const grid = readGrid(frame)
    if (!grid) return

    if (typeof frame.seq === "number") {
      if (this.lastGridSeq !== null && frame.seq <= this.lastGridSeq) return
      this.lastGridSeq = frame.seq
    }
    this.ptyGrid = grid
    this.onPtyGrid(grid, false)
  }

  private handleConnectedFrame(frame: PtyControlFrame, id: string): void {
    this.connId = id
    this.replayGen = typeof frame.gen === "number" ? frame.gen : null
    // A missing owner means the server does not report ownership; null means
    // the server reports that nobody owns the PTY.
    this.connectedOwner = "owner" in frame ? (frame.owner ?? null) : undefined
    this.connectedOwnerEpoch =
      typeof frame.owner_epoch === "number" ? frame.owner_epoch : undefined
    this.connectedOwnerDevice =
      typeof frame.owner_device === "string" ? frame.owner_device : undefined
    this.ptyGrid = readGrid(frame)
    this.lastGridSeq =
      typeof frame.grid_seq === "number" ? frame.grid_seq : null
    this.onConnected(
      id,
      this.connectedOwner,
      this.connectedOwnerEpoch,
      this.connectedOwnerDevice,
    )
    this.onPtyGrid(this.ptyGrid, true)
  }

  protected shouldReconnect(closeCode: number): boolean {
    // Provider failed or exited: surface Reconnect instead of relaunching it.
    if (closeCode === PROVIDER_UNAVAILABLE_CLOSE) {
      this.onConn("failed")
      return false
    }
    if (!this.shouldRetry()) {
      this.onGone()
      return false
    }
    return true
  }

  protected handleError(event: Event): void {
    console.warn("[dux] PTY socket error; reconnect will follow", event)
  }

  get isOpen(): boolean {
    return this.ws !== null && this.ws.readyState === WebSocket.OPEN
  }

  // Copies into a plain ArrayBuffer so callers cannot mutate bytes in flight.
  // Drops sends while `authPaused()` because the app stays mounted behind login.
  sendInput(bytes: Uint8Array): boolean {
    if (authPaused()) return false
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(bytes.slice().buffer)
      return true
    }
    return false
  }

  // Sends `{rows, cols}`; without `takeover`, the server refuses if another
  // device drives the PTY. Returns `false` if dropped (bounds, auth, or closed).
  sendResize(
    rows: number,
    cols: number,
    takeover = false,
    expectedOwner?: string,
  ): boolean {
    if (!ptyGridInBounds(rows, cols)) return false
    if (authPaused()) return false
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      const frame = takeover
        ? expectedOwner === undefined
          ? { rows, cols, takeover: true }
          : { rows, cols, takeover: true, expected_owner: expectedOwner }
        : { rows, cols }
      this.ws.send(JSON.stringify(frame))
      return true
    }
    return false
  }

  // Marks an already-open socket as on screen; sent regardless of ownership.
  sendShown(): boolean {
    return this.sendText({ shown: true })
  }

  // The pane went off screen: `{"viewed":false}` at once, rather than leaving
  // the server believing it is watched until the next beat.
  sendUnviewed(): boolean {
    return this.sendText({ viewed: false })
  }

  private sendText(frame: object): boolean {
    if (authPaused()) return false
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify(frame))
      return true
    }
    return false
  }

  // Periodic liveness/engagement frame: `beat` is echoed back for half-open
  // detection, and `viewed` stamps engagement without claiming ownership.
  sendBeat(n: number, viewed: boolean): boolean {
    if (authPaused()) return false
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify({ beat: n, viewed }))
      return true
    }
    return false
  }
}
