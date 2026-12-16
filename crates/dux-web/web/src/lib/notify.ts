// Single notification entry point (enforced by notifyBoundary.test.ts).
// Raises while signed out are dropped rather than queued, so sign-in does not replay stale errors.

import {
  cloneElement,
  createElement,
  Fragment,
  isValidElement,
  type MouseEvent,
  type ReactNode,
} from "react"
import { toast } from "sonner"

import { ActionButton } from "@/components/ui/action-button"
import { ToastCountdown } from "@/components/ui/sonner"

import { authPaused, subscribeAuth } from "./authGate"
import { type Prose, proseText, renderProse } from "./prose"

/** Plain text or structured prose whose names render as inline code chips; plain strings are never parsed for names. */
export type Notice = string | Prose

export function noticeText(notice: Notice): string {
  return typeof notice === "string" ? notice : proseText(notice)
}

function noticeBody(notice: Notice): ReactNode {
  return typeof notice === "string"
    ? notice
    : createElement(Fragment, null, ...renderProse(notice))
}

/// Fallback window (seconds) used before the bootstrap document lands, matching
/// the config default for `ui.status_clear_seconds`.
export const DEFAULT_STATUS_CLEAR_SECONDS = 6

/** Multiplier over the base window; mirrors `WARNING_CLEAR_FACTOR` in `crates/dux-core/src/statusline.rs`. */
export const WARNING_DURATION_FACTOR = 3

export const ERROR_DURATION_FACTOR = 4

/** Leak-guard ceiling for busy toasts; exceeds `dux_core::statusline::BUSY_TIMEOUT` so live heartbeats reset it before firing. */
export const BUSY_TOAST_MAX_MS = 60_000

/** Excludes `busy`, which uses the leak-guard ceiling instead of the auto-clear window. */
export type FinalTone = "info" | "success" | "warning" | "error"

export interface NotifyOptions {
  /** Raise on a fixed id: an id means replacement, not de-duplication, and a
   * repeated raise on one restarts the countdown and can pin the toast open. */
  id?: string
  /** Pin open (`duration: Infinity`); reserve for cases requiring user action or risk of data loss. */
  sticky?: boolean
  /** Pressing the button does not close the toast; the handler replaces or dismisses it by `id`. */
  action?: NotifyAction
}

export interface NotifyAction {
  label: string
  onClick: () => void
  /** Blurs the button before `onClick` so the toaster does not reclaim focus from a newly opened dialog. */
  opensDialog?: boolean
}

function actionButton(action: NotifyAction): ReactNode {
  return createElement(
    ActionButton,
    {
      purpose: "standard",
      size: "xl",
      // Optional, since a press made from code carries no event.
      onClick: (event?: MouseEvent<HTMLButtonElement>) => {
        // Blur before onClick so sonner's focus restoration does not pull focus
        // back out of a dialog opened by the action.
        if (action.opensDialog === true) event?.currentTarget.blur()
        action.onClick()
      },
      children: action.label,
    },
  )
}

// Module-scoped so raises read the latest config rather than a stale render closure.
let configuredStatusClearSeconds: number | null | undefined = undefined

/** Updates the base auto-clear window from `ui.status_clear_seconds` on bootstrap and reload. */
export function setStatusClearSeconds(secs: number | null | undefined): void {
  configuredStatusClearSeconds = secs
}

export function statusToastDuration(
  tone: string,
  statusClearSeconds: number | null | undefined,
): number {
  if (tone === "busy") return BUSY_TOAST_MAX_MS

  const secs = statusClearSeconds ?? DEFAULT_STATUS_CLEAR_SECONDS
  if (secs <= 0) return Infinity

  const base = secs * 1000
  if (tone === "error") return base * ERROR_DURATION_FACTOR
  if (tone === "warning") return base * WARNING_DURATION_FACTOR
  return base // info / success, and any tone the server adds later
}

const busyGuards = new Map<string, ReturnType<typeof setTimeout>>()

function cancelBusyGuard(id: string): void {
  const handle = busyGuards.get(id)
  if (handle === undefined) return
  clearTimeout(handle)
  busyGuards.delete(id)
}

// Every raise gets a fresh key on its countdown, so a toast replaced on its id
// starts its bar over in the same commit that sonner restarts its timer.
let countdownSeq = 0

// Occupies sonner's description slot on every raise so replacements clear any prior bar;
// the target object receives sonner's assigned id after the raise call returns.
function countdown(tone: string, ms: number | null, target: ToastTarget): ReactNode {
  countdownSeq += 1
  return createElement(ToastCountdown, {
    key: countdownSeq,
    tone,
    ms,
    onStaleHeight: (remainingMs: number | null) => {
      if (target.id !== undefined) remeasure(target.id, remainingMs)
    },
  })
}

type ToastTarget = { id?: string | number }

const RAISER_FOR_TYPE: Record<string, (message: ReactNode, data: object) => string | number> = {
  success: toast.success,
  info: toast.info,
  warning: toast.warning,
  error: toast.error,
  loading: toast.loading,
}

// Workaround for sonner: it remeasures height only on a new title element reference,
// and re-raising resets its timer unless given the remaining duration.
function remeasure(id: string | number, remainingMs: number | null): void {
  const current = toast.getToasts().find((t) => t.id === id)
  if (!current || !("type" in current)) return
  const raise = (current.type && RAISER_FOR_TYPE[current.type]) || toast.message
  const title = typeof current.title === "function" ? current.title() : current.title
  const fresh = isValidElement(title) ? cloneElement(title) : createElement(Fragment, null, title)
  raise(fresh, {
    id,
    dismissible: current.dismissible,
    ...(remainingMs === null ? {} : { duration: Math.max(1, Math.round(remainingMs)) }),
  })
}

// sonner only resets a replaced toast's timer when `duration` changes; subtracting
// 1ms forces a full restart after a hover-pause.
function restartingDuration(id: string | undefined, duration: number): number {
  if (id === undefined || !Number.isFinite(duration)) return duration
  const current = toast.getToasts().find((t) => t.id === id)
  return current && "duration" in current && current.duration === duration
    ? duration - 1
    : duration
}

function raiseFinal(
  tone: string,
  message: ReactNode,
  windowMs: number,
  id?: string,
  action?: NotifyAction,
): void {
  const duration = restartingDuration(id, windowMs)
  const target: ToastTarget = { id }
  const description = countdown(tone, Number.isFinite(duration) ? duration : null, target)
  // sonner merges updates by id, so replacements explicitly set `action: undefined`
  // to clear any previous button.
  const options =
    id === undefined
      ? { duration, description, ...(action ? { action: actionButton(action) } : {}) }
      : { id, duration, description, action: action ? actionButton(action) : undefined }
  const raise =
    tone === "error"
      ? toast.error
      : tone === "warning"
        ? toast.warning
        : tone === "info"
          ? toast.info
          : toast.success
  target.id = raise(message, options)
}

function retireBusy(id: string): void {
  cancelBusyGuard(id)
  toast.dismiss(id)
}

// Retire spinners on sign-out so their guards do not warn after re-login;
// still-running server operations re-send busy once reconnected.
subscribeAuth(() => {
  if (!authPaused()) return
  for (const id of [...busyGuards.keys()]) retireBusy(id)
})

export function notify(tone: FinalTone, message: Notice, opts: NotifyOptions = {}): void {
  if (!noticeText(message)) return
  if (authPaused()) {
    // Still retire any spinner on this id so its guard does not warn after sign-in.
    if (opts.id !== undefined) retireBusy(opts.id)
    return
  }
  if (opts.id !== undefined) cancelBusyGuard(opts.id)
  const duration = opts.sticky
    ? Infinity
    : statusToastDuration(tone, configuredStatusClearSeconds)
  raiseFinal(tone, noticeBody(message), duration, opts.id, opts.action)
}

export function notifyInfo(message: Notice, opts: NotifyOptions = {}): void {
  notify("info", message, opts)
}

export function notifySuccess(message: Notice, opts: NotifyOptions = {}): void {
  notify("success", message, opts)
}

export function notifyWarning(message: Notice, opts: NotifyOptions = {}): void {
  notify("warning", message, opts)
}

export function notifyError(message: Notice, opts: NotifyOptions = {}): void {
  notify("error", message, opts)
}

/** Source of a busy toast's completion; determines the leak-guard warning (`wire` points to dux.log, `local` says the request is still in flight). */
export type BusyOrigin = "wire" | "local"

/** Warning copy that replaces a timed-out spinner without claiming the operation stopped. */
export function strandedBusyMessage(
  message: string,
  origin: BusyOrigin = "wire",
): string {
  const seconds = Math.round(BUSY_TOAST_MAX_MS / 1000)
  if (origin === "local") {
    return `Still waiting on the server for "${message}" after ${seconds} seconds. The request has not been answered yet; nothing has been lost, and the outcome will replace this as soon as it arrives.`
  }
  return `No word from dux about "${message}" for ${seconds} seconds. The operation may still be running, and the connection may simply have dropped. Check dux.log if it never reports back.`
}

/** Raises or replaces a busy spinner armed with a non-sticky leak-guard warning;
 * the real completion still replaces it on `id` if it arrives later. */
export function notifyBusy(
  message: Notice,
  opts: { id: string; origin?: BusyOrigin },
): void {
  if (!noticeText(message)) return
  if (authPaused()) {
    retireBusy(opts.id)
    return
  }
  const duration = statusToastDuration("busy", null)
  const origin = opts.origin ?? "wire"
  cancelBusyGuard(opts.id)
  busyGuards.set(
    opts.id,
    setTimeout(() => {
      busyGuards.delete(opts.id)
      notify("warning", strandedBusyMessage(noticeText(message), origin), { id: opts.id })
    }, duration),
  )
  toast.loading(noticeBody(message), {
    id: opts.id,
    duration,
    description: countdown("busy", null, { id: opts.id }),
  })
}

/** Routes a wire status tone by `id`; maps `info` to `success` because the engine
 * has no success tone, and lets unrecognized tones fall through neutrally. */
export function notifyStatus(
  tone: string,
  message: Notice,
  opts: { id: string; sticky?: boolean; action?: NotifyAction },
): void {
  if (!noticeText(message)) return
  if (tone === "busy") {
    notifyBusy(message, { id: opts.id })
    return
  }
  notify(tone === "info" ? "success" : (tone as FinalTone), message, opts)
}

export function dismissNotification(id: string): void {
  cancelBusyGuard(id)
  toast.dismiss(id)
}
