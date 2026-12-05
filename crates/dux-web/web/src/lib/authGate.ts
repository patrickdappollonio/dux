// Client-side auth state machine coordinating HTTP refusals (`apiFetch.ts`), socket auth closes,
// instance-mismatch detection, and the refusal/status disagreement circuit breaker; sign-out preserves page state.

import { useSyncExternalStore } from "react"

import {
  type AuthStatus,
  fetchAuthStatus,
  normalizeAuthStatus,
  postLogin,
  type LoginAnswer,
  type StatusAnswer,
} from "./authApi"
import {
  postLogout,
  postPassword,
  type LogoutAnswer,
  type PasswordAnswer,
} from "./authActions"
import { noteBootInstance, noteReportedInstance, openedInstance } from "./duxInstance"

export { normalizeAuthStatus }
export type { AuthStatus }

// Server WebSocket close codes for ended sessions (4401) and blocked addresses (4403).
export const AUTH_REQUIRED_CLOSE = 4401
export const AUTH_BLOCKED_CLOSE = 4403

export function isAuthCloseCode(code: number): boolean {
  return code === AUTH_REQUIRED_CLOSE || code === AUTH_BLOCKED_CLOSE
}

/// Why the login page is up, which decides the sentence above the form.
export type SignOutReason =
  /** The first look found a password and no session. */
  | "required"
  /** A session that was in use ended underneath the page. */
  | "expired"
  /** The user signed out from the menu. */
  | "signed_out"
  /** The password changed, which signs every browser out. */
  | "password_changed"
  /** The first password was set from here, and it applies here. */
  | "password_set"

export type AuthPhase =
  | { kind: "checking" }
  /** `status` is null when the server answered without the document. */
  | { kind: "open"; status: AuthStatus | null }
  | { kind: "signed_out"; status: AuthStatus | null; reason: SignOutReason }
  | { kind: "blocked" }
  | { kind: "broken"; detail: string }
  /** The first look got no answer at all. */
  | { kind: "unreachable"; timedOut: boolean }
  /** Circuit breaker tripped: protected routes keep refusing a session status calls valid. */
  | { kind: "stuck" }
  /** A different dux instance answered at this address; cleared only by reloading. */
  | { kind: "other_dux" }
  /** Something that is not dux answers at this address. */
  | { kind: "not_dux" }

/** Maps an AuthStatus to its phase; broken auth takes precedence over sign-in checks. */
export function phaseForStatus(status: AuthStatus): AuthPhase {
  if (status.auth_broken !== null) return { kind: "broken", detail: status.auth_broken }
  if (status.required_here && !status.signed_in) {
    return { kind: "signed_out", status, reason: "required" }
  }
  return { kind: "open", status }
}

let phase: AuthPhase = { kind: "checking" }
let epoch = 0
let generation = 0
let probeSeq = 0
// Transitions into `open`, used to ignore stale post-logout/password-change
// status reads if a newer session started while they were in flight.
let opens = 0
let appliedProbeSeq = 0
const listeners = new Set<() => void>()
const openListeners = new Set<() => void>()

function setPhase(next: AuthPhase, fromProbe = false): void {
  // Nothing more from this address reaches the page: only a reload leaves.
  if (phase.kind === "other_dux") return
  const wasOpen = phase.kind === "open"
  const isOpen = next.kind === "open"
  if (wasOpen && !isOpen) epoch++
  if (isOpen && !wasOpen) opens++
  if (!fromProbe) generation++
  phase = next
  for (const l of [...listeners]) l()
  if (isOpen && !wasOpen) for (const l of [...openListeners]) l()
}

export function getAuthPhase(): AuthPhase {
  return phase
}

/** Increments whenever the page leaves `open`, so stale refusals from an ended session are ignored. */
export function authEpoch(): number {
  return epoch
}

/** True while on a gate screen and protected requests should pause; false during
 *  `checking` so pages that never call `initAuthGate` still work. */
export function authPaused(): boolean {
  return phase.kind !== "open" && phase.kind !== "checking"
}

export function subscribeAuth(listener: () => void): () => void {
  listeners.add(listener)
  return () => listeners.delete(listener)
}

/** Runs on every transition into `open` (initial boot and each subsequent sign-in). */
export function onAuthOpen(listener: () => void): () => void {
  openListeners.add(listener)
  return () => openListeners.delete(listener)
}

export function useAuthPhase(): AuthPhase {
  return useSyncExternalStore(subscribeAuth, getAuthPhase, getAuthPhase)
}

/** True when this page is open with an active password session it can sign out of. */
export function hasSessionToEnd(p: AuthPhase): boolean {
  return p.kind === "open" && p.status !== null && p.status.password_set && p.status.signed_in
}

export function currentAuthStatus(): AuthStatus | null {
  return phase.kind === "open" || phase.kind === "signed_out" ? phase.status : null
}

/** Disagreements within the quiet window before transitioning to `stuck`. */
export const MAX_AUTH_DISAGREEMENTS = 3
/** Initial reopen delay (ms); doubled on each consecutive disagreement. */
export const AUTH_DISAGREEMENT_BASE_MS = 1000
/** Quiet interval (ms) after which the disagreement count resets. */
export const AUTH_DISAGREEMENT_QUIET_MS = 60_000

let disagreements = 0
let lastDisagreementAt = 0

type Origin = "init" | "direct" | "probe" | "after_refusal"

function applyAnswer(answer: StatusAnswer, reason: SignOutReason, origin: Origin): void {
  // A probe's answer moves the page without moving the generation, so a newer
  // probe still in flight is not invalidated by an older one landing first.
  const fromProbe = origin === "probe" || origin === "after_refusal"
  switch (answer.kind) {
    case "status": {
      const verdict =
        origin === "init"
          ? noteBootInstance(answer.status.instance)
          : noteReportedInstance(answer.status.instance)
      if (verdict === "different") {
        setPhase({ kind: "other_dux" }, fromProbe)
        return
      }
      const next = phaseForStatus(answer.status)
      if (next.kind === "signed_out") {
        setPhase({ ...next, reason }, fromProbe)
        return
      }
      if (next.kind === "open" && origin === "after_refusal") {
        reopenAfterDisagreement(next)
        return
      }
      setPhase(next, fromProbe)
      return
    }
    case "blocked":
      setPhase({ kind: "blocked" }, fromProbe)
      return
    case "broken":
      setPhase({ kind: "broken", detail: answer.detail }, fromProbe)
      return
    case "not_dux":
      setPhase({ kind: "not_dux" }, fromProbe)
      return
    case "unknown":
      // Older server without a status document: boot open from `checking`, leave other phases alone.
      if (phase.kind === "checking") setPhase({ kind: "open", status: null }, fromProbe)
      return
    case "unreachable":
      if (phase.kind !== "checking") return
      // Immediate failure on boot opens the app so the offline overlay handles retries;
      // a deadline timeout shows the unreachable screen with Retry.
      setPhase(
        answer.timedOut
          ? { kind: "unreachable", timedOut: true }
          : { kind: "open", status: null },
        fromProbe,
      )
      return
  }
}

function reopenAfterDisagreement(next: AuthPhase): void {
  const now = Date.now()
  if (now - lastDisagreementAt > AUTH_DISAGREEMENT_QUIET_MS) disagreements = 0
  lastDisagreementAt = now
  disagreements++
  if (disagreements >= MAX_AUTH_DISAGREEMENTS) {
    setPhase({ kind: "stuck" })
    return
  }
  const at = generation
  setTimeout(
    () => {
      if (generation === at) setPhase(next)
    },
    AUTH_DISAGREEMENT_BASE_MS * 2 ** (disagreements - 1),
  )
}

export async function initAuthGate(): Promise<void> {
  const at = generation
  const answer = await fetchAuthStatus()
  if (generation !== at) return
  applyAnswer(answer, "required", "init")
}

/** Re-probes auth from a gate screen's Retry action, resetting the disagreement breaker. */
export async function retryAuthGate(): Promise<void> {
  disagreements = 0
  lastDisagreementAt = 0
  if (phase.kind === "unreachable" || phase.kind === "stuck") setPhase({ kind: "checking" })
  if (phase.kind === "checking") {
    await initAuthGate()
    return
  }
  await probeAuth("required", { fresh: true })
}

let probe: { generation: number; promise: Promise<void> } | null = null

/** Re-reads auth status and applies the result unless the page moved or a newer probe won.
 *  Shares an in-flight probe within the same generation unless `opts.fresh` is set. */
export function probeAuth(
  reason: SignOutReason = "expired",
  opts: { fresh?: boolean; origin?: Origin } = {},
): Promise<void> {
  if (!opts.fresh && probe !== null && probe.generation === generation) return probe.promise
  const at = generation
  const seq = ++probeSeq
  const origin = opts.origin ?? "probe"
  const promise = fetchAuthStatus().then((answer) => {
    if (generation !== at || seq < appliedProbeSeq) return
    appliedProbeSeq = seq
    applyAnswer(answer, reason, origin)
  })
  const entry = { generation: at, promise }
  probe = entry
  void promise.finally(() => {
    if (probe === entry) probe = null
  })
  return promise
}

// Set while an explicit sign-out or password change is in flight so resulting
// socket closes and probes keep that reason rather than labeling the session expired.
let signingOut = false
let changingPassword: "password_set" | "password_changed" | null = null

function actInFlight(): boolean {
  return signingOut || changingPassword !== null
}

/** Checks status after an app socket drop, since browsers report refused upgrades as 1006. */
export function probeAfterDrop(): Promise<void> {
  if (phase.kind !== "open" || actInFlight()) return Promise.resolve()
  return probeAuth("expired")
}

/** Re-reads auth status while the page is open. */
export function refreshAuthStatus(): Promise<void> {
  if (phase.kind !== "open") return Promise.resolve()
  return probeAuth("expired", { fresh: true })
}

export function reportUnauthorized(): void {
  if (phase.kind !== "open" && phase.kind !== "checking") return
  // When the boot instance is known, verify via status before showing login so a
  // different dux at this address triggers `other_dux` instead of its login screen.
  if (openedInstance() !== null && !actInFlight()) {
    // One check per session: a newer session's refusal gets its own.
    const pending = unauthorizedCheck
    if (pending !== null && pending.epoch === epoch && pending.opens === opens) return
    const atEpoch = epoch
    const atOpens = opens
    const check = fetchAuthStatus()
      .then((answer) => {
        if (epoch !== atEpoch || opens !== atOpens) return
        if (phase.kind !== "open" && phase.kind !== "checking") return
        if (coveredBy(answer)) return
        signOutForRefusal()
      })
      .finally(() => {
        // Only its own: a newer session's check is not this one's to clear.
        if (unauthorizedCheck === entry) unauthorizedCheck = null
      })
    const entry = { epoch: atEpoch, opens: atOpens, check }
    unauthorizedCheck = entry
    return
  }
  signOutForRefusal()
}

// In-flight instance check for `reportUnauthorized`, deduplicated per `(epoch, opens)` session.
let unauthorizedCheck: { epoch: number; opens: number; check: Promise<void> } | null = null

function signOutForRefusal(): void {
  const reason: SignOutReason = signingOut
    ? "signed_out"
    : changingPassword !== null
      ? changingPassword
      : "expired"
  setPhase({ kind: "signed_out", status: currentAuthStatus(), reason })
  // Refresh login-page metadata; outside an explicit sign-out/password change,
  // a "signed in" answer feeds the disagreement circuit breaker.
  void probeAuth(reason, { origin: actInFlight() ? "probe" : "after_refusal" })
}

/** Probes status after a bare 401 (no dux error code), which may come from an auth proxy or non-dux server. */
export function reportUnrecognizedRefusal(): void {
  if (phase.kind !== "open" && phase.kind !== "checking") return
  void probeAuth("expired", { fresh: true })
}

// Transitions to `not_dux` or `other_dux` and returns true when the status shows this address changed servers.
function coveredBy(answer: StatusAnswer): boolean {
  if (answer.kind === "not_dux") {
    setPhase({ kind: "not_dux" })
    return true
  }
  if (answer.kind === "status" && noteReportedInstance(answer.status.instance) === "different") {
    setPhase({ kind: "other_dux" })
    return true
  }
  return false
}

function covered(): boolean {
  return phase.kind === "other_dux" || phase.kind === "not_dux"
}

/** Verifies before socket reconnect that this address still serves the same dux instance;
 *  allows reconnect immediately when no boot instance was recorded. */
export function sameDuxBeforeReconnect(): boolean | Promise<boolean> {
  if (openedInstance() === null) return true
  if (covered()) return false
  return fetchAuthStatus().then((answer) => !coveredBy(answer))
}

export function reportOtherDux(): void {
  setPhase({ kind: "other_dux" })
}

/** Checks via status that this address still serves the same dux before reloading;
 *  puts up `not_dux` or `other_dux` if not. */
export async function confirmedSameDux(): Promise<boolean> {
  const at = generation
  const answer = await fetchAuthStatus()
  if (covered() || generation !== at) return false
  if (coveredBy(answer)) return false
  return answer.kind === "status"
}

export function reportBlocked(): void {
  setPhase({ kind: "blocked" })
}

export function reportBroken(detail: string): void {
  setPhase({ kind: "broken", detail })
}

export function reportSocketAuthClose(code: number): void {
  if (code === AUTH_BLOCKED_CLOSE) {
    if (phase.kind !== "blocked") setPhase({ kind: "blocked" })
    return
  }
  if (code === AUTH_REQUIRED_CLOSE) reportUnauthorized()
}

export const COOKIE_NOT_KEPT =
  "The password was right, but this browser did not keep the sign-in. It may be blocking cookies for this address, or dux may be marking the cookie HTTPS-only while you reach it over plain HTTP. Allow cookies for this page, or check cookie_secure in the [server.auth] section of config.toml."

/** Login result, or `gate` if the address changed servers and put up a cover. */
export type SignInAnswer = LoginAnswer | { kind: "gate" }

/** Signs in; opens even if the follow-up status read fails because login succeeded. */
export async function signIn(password: string): Promise<SignInAnswer> {
  // The password goes only to the dux this page opened on.
  if (coveredBy(await fetchAuthStatus())) return { kind: "gate" }
  const answer = await postLogin(password)
  switch (answer.kind) {
    case "ok": {
      disagreements = 0
      const after = await fetchAuthStatus()
      if (coveredBy(after)) return { kind: "gate" }
      if (after.kind === "unknown" || after.kind === "unreachable") {
        setPhase({ kind: "open", status: null })
        return answer
      }
      if (
        after.kind === "status" &&
        after.status.auth_broken === null &&
        after.status.required_here &&
        !after.status.signed_in
      ) {
        // Login succeeded but the session did not stick (browser rejected the cookie).
        setPhase({ kind: "signed_out", status: after.status, reason: "required" })
        return { kind: "refused", message: COOKIE_NOT_KEPT }
      }
      applyAnswer(after, "required", "direct")
      return answer
    }
    case "blocked":
      setPhase({ kind: "blocked" })
      return answer
    case "broken":
      setPhase({ kind: "broken", detail: answer.detail })
      return answer
    default:
      return answer
  }
}

/** Sign-out result: `reopened` when no password applies here so the app reopened;
 *  `gate` when a blocked/broken/server-mismatch screen took over. */
export type SignOutAnswer =
  | { kind: "ok"; reopened?: true }
  | { kind: "gate" }
  | Exclude<LogoutAnswer, { kind: "ok" } | { kind: "gate" }>

/** Ends this browser's session; only moves to signed-out after the server answers,
 *  keeping the `"signed_out"` reason across socket closes triggered by the logout. */
export async function signOut(): Promise<SignOutAnswer> {
  signingOut = true
  try {
    if (coveredBy(await fetchAuthStatus())) return { kind: "gate" }
    const answer = await postLogout()
    if (answer.kind !== "ok") return answer
    const at = opens
    const after = await fetchAuthStatus()
    // Signed in again meanwhile: that session is newer than this read.
    if (opens !== at) return { kind: "ok" }
    if (coveredBy(after)) return { kind: "gate" }
    if (after.kind === "blocked" || after.kind === "broken") {
      applyAnswer(after, "signed_out", "direct")
      return { kind: "gate" }
    }
    if (
      after.kind === "status" &&
      after.status.auth_broken === null &&
      !after.status.required_here
    ) {
      // Nothing to sign in to from here: say so rather than flicker.
      setPhase({ kind: "open", status: after.status })
      return { kind: "ok", reopened: true }
    }
    setPhase({
      kind: "signed_out",
      status: after.kind === "status" ? after.status : currentAuthStatus(),
      reason: "signed_out",
    })
    return { kind: "ok" }
  } finally {
    signingOut = false
  }
}

/** Changes or sets the password, preserving the change reason across socket closes;
 *  connections where the password does not apply stay open. */
export async function changePassword(write: {
  current?: string
  next: string
}): Promise<PasswordAnswer> {
  const reason = write.current === undefined ? "password_set" : "password_changed"
  changingPassword = reason
  try {
    // A covered page sent nothing; the cover already says why.
    if (coveredBy(await fetchAuthStatus())) return { kind: "signed_out" }
    const answer = await postPassword(write)
    if (answer.kind !== "ok") return answer
    const at = opens
    const after = await fetchAuthStatus()
    // Signed in again meanwhile: that session is newer than this read.
    if (opens !== at) return answer
    if (coveredBy(after)) return answer
    if (after.kind === "status" && after.status.required_here && !after.status.signed_in) {
      setPhase({ kind: "signed_out", status: after.status, reason })
    } else if (after.kind === "status" || after.kind === "blocked" || after.kind === "broken") {
      applyAnswer(after, reason, "direct")
    }
    return answer
  } finally {
    changingPassword = null
  }
}
