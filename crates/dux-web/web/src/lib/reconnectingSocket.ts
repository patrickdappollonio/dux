import {
  authPaused,
  isAuthCloseCode,
  onAuthOpen,
  reportSocketAuthClose,
} from "./authGate"
import {
  reconnectAttemptBudget,
  reconnectAttemptTimeoutMs,
  reconnectBackoffCapMs,
} from "./connectionTiming"
import { RECONNECT_MIN_MS, planNextAttempt } from "./reconnectSchedule"
import type { ConnState } from "./types"

export { RECONNECT_MIN_MS }

/// Reconnect lifecycle phase published through `onPlan`.
export type ReconnectPhase = "waiting" | "connecting" | "given_up" | "open"

export type ReconnectPlanEvent = {
  phase: ReconnectPhase
  /// Attempt index for this phase (failed while waiting, in flight while
  /// connecting, total on give-up, succeeded on open; `0` before any failure).
  attempt: number
  /// The configured budget, where `0` means unlimited. Carried so a surface can
  /// say "of 8" without reading config itself.
  budget: number
  /// Epoch ms (`Date.now()`) of the next attempt while waiting, else `null`.
  /// Wall clock rather than countdown so a 1s UI ticker stays accurate.
  nextAttemptAt: number | null
  /// How long the attempt in flight (or the next one) may sit unopened.
  attemptTimeoutMs: number
}

/// How long a socket must stay open before the open counts as evidence that the
/// connection works. Receiving a frame proves health immediately.
export const HEALTHY_SETTLE_MS = 2_000

/// Per-subclass reconnect options; defaults match the events socket.
export type ReconnectPolicy = {
  /// Stop scheduling retries while `document.visibilityState === "hidden"`.
  parkWhileHidden: boolean
  /// Checked before every attempt; returning `false` holds and re-arms
  /// without ending the loop.
  canRetry: () => boolean
  /// The backoff ceiling, read at each doubling so a config change applies to
  /// the next gap rather than to the next page load.
  backoffCapMs: () => number
  /// Consecutive failed attempts before giving up (`0` never gives up).
  /// Read per failure so a config reload applies mid-outage.
  attemptBudget: () => number
  /// Checked before each attempt after the first open; `false` holds the
  /// retry. A synchronous `true` opens immediately without a microtask.
  preflight?: () => boolean | Promise<boolean>
}

// Shared reconnecting WebSocket base with capped backoff, attempt budget,
// wake signals, and sign-in gate (`authGate.ts`) coordination.
export abstract class ReconnectingSocket {
  protected url: string
  protected ws: WebSocket | null = null
  // Consecutive failed attempts (including connect timeouts); reset on health or `connect()`.
  private failures = 0
  // The number of the attempt in flight, for the plan a surface renders.
  private attempt = 0
  // Budget exhausted; no timer is armed, but unlike `stopped`, a wake signal
  // revives it.
  private givenUp = false
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null
  // Armed while a socket is CONNECTING; see `reconnectAttemptTimeoutMs`.
  private connectTimer: ReturnType<typeof setTimeout> | null = null
  // Armed from an open until that open has earned the reset; see
  // `HEALTHY_SETTLE_MS`.
  private settleTimer: ReturnType<typeof setTimeout> | null = null
  protected closedByUser = false
  // Server or subclass refused further retries; no wake signal revives it,
  // only an explicit `connect()`.
  private stopped = false
  // Terminal teardown; unlike `stopped`, not even `connect()` revives a
  // disposed socket.
  private disposed = false
  private readonly policy: ReconnectPolicy
  // Whether any attempt has opened yet: the first connect is the page's own
  // boot, which has nothing to compare against.
  private everOpened = false
  private preflighting = false
  private wakeAttached = false
  private authUnsubscribe: (() => void) | null = null

  onConn: (state: ConnState) => void = () => {}
  // Fired after the socket (re)opens and the subclass's `onSocketOpen` hook has
  // run, so the consumer can re-fetch or re-arm after every open.
  onOpen: () => void = () => {}
  // Fired once per drop when a reconnect is intended (including when parked),
  // not on user `close()` or terminal stop.
  onReconnecting: () => void = () => {}
  // Fired once by `dispose()`, so a consumer can stop the work it scheduled for
  // this socket's sake.
  onDispose: () => void = () => {}
  // Published on every timer arming, attempt start, give-up, and open.
  onPlan: (plan: ReconnectPlanEvent) => void = () => {}

  constructor(url: string, policy: Partial<ReconnectPolicy> = {}) {
    this.url = url
    this.policy = {
      parkWhileHidden: policy.parkWhileHidden ?? false,
      // The sign-in gate comes first: a signed-out page opens nothing, whatever
      // the socket's own gate says.
      canRetry: () => !authPaused() && (policy.canRetry ?? (() => true))(),
      backoffCapMs: policy.backoffCapMs ?? reconnectBackoffCapMs,
      attemptBudget: policy.attemptBudget ?? reconnectAttemptBudget,
      preflight: policy.preflight,
    }
  }

  // Explicit (re)connect: resets backoff, `closedByUser`, `stopped`, and
  // `givenUp`. Inert once disposed.
  connect(): void {
    if (this.disposed) {
      // Debug rather than a warning: a late `connect()` on a disposed socket is
      // an ordering artefact of an unmount, not a fault the user can act on.
      console.debug("[dux] ignoring connect() on a disposed socket", this.url)
      return
    }
    this.closedByUser = false
    this.stopped = false
    this.givenUp = false
    this.failures = 0
    this.clearRetryTimer()
    this.attachWakeSignals()
    this.attachAuthResume()
    // Explicit connects obey the same identity gate as automatic retries. A
    // closed gate defers the attach and polls without growing the fresh backoff.
    if (!this.policy.canRetry()) {
      this.armHeldRetry()
      return
    }
    this.open()
  }

  // Wake-signal reconnect: idempotent if live/connecting, clears `closedByUser`
  // and a spent budget, and preserves grown backoff for the next failure.
  resumeNow(): void {
    if (this.stopped) return
    if (this.ws !== null) return
    this.attachWakeSignals()
    // Resume signals can precede visibility. A parking socket waits until the
    // page is visible so its first resize can establish PTY ownership.
    if (this.parked()) return
    this.closedByUser = false
    // A wake signal revives a spent budget because device/page return is new
    // evidence that the prior outage may have ended.
    if (this.givenUp) {
      this.givenUp = false
      this.failures = 0
    }
    if (!this.policy.canRetry()) {
      // Gate shut: poll without growing delay, leaving any armed timer in place
      // across repeated wake signals.
      if (this.reconnectTimer === null) this.armHeldRetry()
      return
    }
    this.clearRetryTimer()
    this.open()
  }

  // Closes an OPEN socket without setting `closedByUser` so normal close
  // events and backoff run; ignores CONNECTING sockets to avoid restarting.
  dropForRetry(): void {
    const ws = this.ws
    if (ws === null) return
    if (ws.readyState !== WebSocket.OPEN) return
    ws.close()
  }

  // Page `freeze` hook: cancels retry timers and abandons any CONNECTING
  // socket without spending a failure; leaves an OPEN socket alone.
  park(): void {
    this.clearRetryTimer()
    const ws = this.ws
    if (ws === null) return
    if (ws.readyState === WebSocket.OPEN) return
    this.detachAndClose(ws)
    this.onConn("closed")
    if (this.closedByUser || this.stopped) return
    if (this.parked()) return
    this.armHeldRetry()
  }

  private open(): void {
    const preflight = this.policy.preflight
    if (preflight === undefined || !this.everOpened) {
      this.openNow()
      return
    }
    if (this.preflighting) return
    let verdict: boolean | Promise<boolean>
    try {
      verdict = preflight()
    } catch {
      // A check that cannot run is no answer: attempt as before.
      verdict = true
    }
    if (verdict === true) {
      this.openNow()
      return
    }
    this.preflighting = true
    void Promise.resolve(verdict)
      .catch(() => true)
      .finally(() => {
        this.preflighting = false
      })
      .then((go) => {
        if (this.closedByUser || this.stopped || this.disposed || this.ws !== null) return
        if (!go || !this.policy.canRetry()) {
          if (this.reconnectTimer === null) this.armHeldRetry()
          return
        }
        this.openNow()
      })
  }

  private openNow(): void {
    // Detach any prior socket before replacing `this.ws` so its async `onclose`
    // cannot null the new socket.
    if (this.ws !== null) this.detachAndClose(this.ws)
    this.attempt = this.failures + 1
    this.onConn("connecting")
    this.emitPlan("connecting", this.attempt, null)
    const ws = new WebSocket(this.openUrl())
    this.configureSocket(ws)
    this.ws = ws
    this.armConnectTimer(ws)

    ws.onopen = () => {
      // Ignore late callbacks from a socket already replaced by a newer open.
      if (this.ws !== ws) return
      this.everOpened = true
      this.clearConnectTimer()
      // Require the open to last (or receive a frame) before resetting backoff,
      // so open-then-drop flaps still double.
      this.armHealthySettle()
      this.onSocketOpen()
      this.onConn("open")
      this.emitPlan("open", this.attempt, null)
      this.onOpen()
    }

    ws.onmessage = (event) => {
      if (this.ws !== ws) return
      // A frame crossed the connection: that is the proof the settle window is
      // waiting for, so stop waiting.
      this.markHealthy()
      this.handleMessage(event)
    }

    ws.onclose = (event) => {
      if (this.ws !== ws) return
      this.clearConnectTimer()
      // This open never earned the reset. Left armed, the timer would fire during
      // the very wait it is supposed to be lengthening.
      this.clearSettleTimer()
      this.ws = null
      // Auth closes (4401/4403) do not spend retry budget; report to the auth gate
      // before `onConn("closed")` so listeners see the signed-out state.
      const authClose = !this.closedByUser && isAuthCloseCode(event.code)
      if (authClose) reportSocketAuthClose(event.code)
      this.onConn("closed")
      if (this.closedByUser || authClose) return
      if (!this.shouldReconnect(event.code)) {
        this.stopped = true
        return
      }
      this.scheduleReconnect()
    }

    // `onerror` is followed by `onclose`; let the close handler drive reconnect.
    ws.onerror = (event) => {
      this.handleError(event)
    }
  }

  private scheduleReconnect(): void {
    if (this.reconnectTimer !== null) return
    // Signed out: a drop now says nothing about the network, and the sign-in
    // resumes the socket, so hold without counting it.
    if (authPaused()) return
    this.failures++
    this.onReconnecting()
    // Hidden pages throttle/freeze timers, so parked sockets schedule nothing
    // and do not spend the give-up budget; wake signals resume them.
    if (this.parked()) return
    const step = planNextAttempt({
      failures: this.failures,
      capMs: this.policy.backoffCapMs(),
      budget: this.policy.attemptBudget(),
    })
    if (step.kind === "give_up") {
      this.givenUp = true
      this.clearRetryTimer()
      this.onConn("failed")
      this.emitPlan("given_up", step.attempts, null)
      return
    }
    this.armRetryTimer(step.delayMs)
  }

  private parked(): boolean {
    return (
      this.policy.parkWhileHidden &&
      typeof document !== "undefined" &&
      document.visibilityState === "hidden"
    )
  }

  // Gate-held poll: leaves `failures` unchanged and polls at `backoffCapMs`
  // as a fallback while waiting for the gate opener to call `resumeNow()`.
  private armHeldRetry(): void {
    this.armRetryTimer(this.policy.backoffCapMs())
  }

  private armRetryTimer(delay: number): void {
    this.emitPlan("waiting", this.failures, Date.now() + delay)
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null
      if (this.closedByUser || this.stopped) return
      if (this.parked()) return
      // Re-check at fire time; if still gated, keep polling without giving up.
      if (!this.policy.canRetry()) {
        this.armHeldRetry()
        return
      }
      this.open()
    }, delay)
  }

  // Publish the schedule. The timeout and the budget are read here rather than
  // captured, so a config reload reaches the next plan a surface renders.
  private emitPlan(
    phase: ReconnectPhase,
    attempt: number,
    nextAttemptAt: number | null,
  ): void {
    this.onPlan({
      phase,
      attempt,
      budget: this.policy.attemptBudget(),
      nextAttemptAt,
      attemptTimeoutMs: reconnectAttemptTimeoutMs(),
    })
  }

  // Abandons a socket stuck in CONNECTING past `reconnectAttemptTimeoutMs`
  // and hands off to the retry schedule.
  private armConnectTimer(ws: WebSocket): void {
    this.clearConnectTimer()
    this.connectTimer = setTimeout(() => {
      this.connectTimer = null
      if (this.ws !== ws) return
      this.detachAndClose(ws)
      this.onConn("closed")
      if (this.closedByUser || this.stopped) return
      this.scheduleReconnect()
    }, reconnectAttemptTimeoutMs())
  }

  // Clears handlers before closing so queued callbacks cannot touch state;
  // callers decide what state transitions and retries follow.
  private detachAndClose(ws: WebSocket): void {
    this.clearConnectTimer()
    this.clearSettleTimer()
    ws.onopen = null
    ws.onmessage = null
    ws.onclose = null
    ws.onerror = null
    if (this.ws === ws) this.ws = null
    ws.close()
  }

  private clearConnectTimer(): void {
    if (this.connectTimer !== null) {
      clearTimeout(this.connectTimer)
      this.connectTimer = null
    }
  }

  private armHealthySettle(): void {
    this.clearSettleTimer()
    this.settleTimer = setTimeout(() => {
      this.settleTimer = null
      this.markHealthy()
    }, HEALTHY_SETTLE_MS)
  }

  private clearSettleTimer(): void {
    if (this.settleTimer !== null) {
      clearTimeout(this.settleTimer)
      this.settleTimer = null
    }
  }

  private clearRetryTimer(): void {
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer)
      this.reconnectTimer = null
    }
  }

  // Attached on first `connect()` and detached only on `dispose()` so a
  // lifecycle `close()` still hears the return signals.
  private attachWakeSignals(): void {
    if (this.wakeAttached) return
    // Guard method existence too: tests and non-browser runs may stub partial globals.
    if (
      typeof window === "undefined" ||
      typeof document === "undefined" ||
      typeof document.addEventListener !== "function" ||
      typeof window.addEventListener !== "function"
    ) {
      return
    }
    this.wakeAttached = true
    document.addEventListener("visibilitychange", this.onVisibilityWake)
    window.addEventListener("pageshow", this.onWake)
    window.addEventListener("focus", this.onWake)
    window.addEventListener("online", this.onWake)
  }

  private detachWakeSignals(): void {
    if (!this.wakeAttached) return
    this.wakeAttached = false
    document.removeEventListener("visibilitychange", this.onVisibilityWake)
    window.removeEventListener("pageshow", this.onWake)
    window.removeEventListener("focus", this.onWake)
    window.removeEventListener("online", this.onWake)
  }

  // Subscribed on first `connect()` and retired only on `dispose()`.
  private attachAuthResume(): void {
    if (this.authUnsubscribe !== null) return
    this.authUnsubscribe = onAuthOpen(() => {
      this.resumeNow()
    })
  }

  // Arrow properties, so the same function identity is added and removed and so
  // `this` is the socket rather than the event target.
  private readonly onWake = (): void => {
    this.resumeNow()
  }

  private readonly onVisibilityWake = (): void => {
    // Going hidden is not a wake. A parking socket answers it by simply not
    // scheduling anything on the next drop.
    if (document.visibilityState !== "visible") return
    this.resumeNow()
  }

  // Lifecycle close (e.g. `pagehide`): stops retries and closes the socket,
  // but keeps wake listeners attached so returning to the page revives it.
  close(): void {
    this.closedByUser = true
    this.clearRetryTimer()
    this.clearConnectTimer()
    this.clearSettleTimer()
    this.ws?.close()
  }

  // Permanent teardown (pane unmount or target switch): closes the socket
  // and detaches wake and auth listeners.
  dispose(): void {
    const first = !this.disposed
    this.disposed = true
    this.stopped = true
    this.detachWakeSignals()
    this.authUnsubscribe?.()
    this.authUnsubscribe = null
    this.close()
    if (first) this.onDispose()
  }

  // Resets retry backoff once the connection is proven healthy (after
  // `HEALTHY_SETTLE_MS`, on first frame, or from a subclass readiness signal).
  protected markHealthy(): void {
    this.clearSettleTimer()
    this.failures = 0
  }

  // The address each open dials; a subclass adds what can change between opens.
  protected openUrl(): string {
    return this.url
  }

  // Hook to configure a new WebSocket before handlers attach (default no-op).
  protected configureSocket(ws: WebSocket): void {
    void ws
  }

  // Run subclass-specific work on every (re)open, before `onOpen` fires.
  protected abstract onSocketOpen(): void

  // Handle one server frame. EventsSocket parses text; PtySocket splits binary
  // (PTY bytes) from the text control frames.
  protected abstract handleMessage(event: MessageEvent): void

  // Consulted on unexpected close before reconnecting; returning `false`
  // stops retries until an explicit `connect()` (default: always retry).
  protected shouldReconnect(closeCode: number): boolean {
    void closeCode
    return true
  }

  // Hook for the socket's `error` event (default no-op).
  protected handleError(event: Event): void {
    void event
  }
}
