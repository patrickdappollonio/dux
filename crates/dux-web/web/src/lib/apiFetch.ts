// Protected HTTP requests go through here (public auth routes in `authApi.ts` call `fetch` directly).
// 2xx answers still deliver after a session ends; auth refusals from an ended session are not reported to the gate.

import { apiUrl } from "./apiBase"
import { brokenDetail, isAuthRequired, isBlocked, readErrorBody, str } from "./authErrors"
import {
  authEpoch,
  authPaused,
  reportBlocked,
  reportBroken,
  reportUnauthorized,
  reportUnrecognizedRefusal,
} from "./authGate"
import { PAGE_HEADER, actingPageIds } from "./pageSeat"
import { ROW_DRIVEN_STATUS } from "./rowDriven"
import { takeoverRefusalFor } from "./takeoverFlight"

/** The header in which dux names the reason of an answer that is not a 2xx. */
export const REASON_HEADER = "x-dux-reason"

// Thrown when the auth gate stops a request (`not_sent` before leaving, `refused` by the server).
// Callers need not special-case it: the auth screen is already shown and notifications are held.
export class AuthInterruptedError extends Error {
  readonly status = 401
  readonly reason: "not_sent" | "refused"
  readonly refusal: "signed_out" | "blocked" | "broken" | null
  constructor(
    reason: "not_sent" | "refused",
    refusal: "signed_out" | "blocked" | "broken" | null = null,
  ) {
    super(gateSentence(reason, refusal))
    this.name = "AuthInterruptedError"
    this.reason = reason
    this.refusal = refusal
  }
}

function gateSentence(
  reason: "not_sent" | "refused",
  refusal: "signed_out" | "blocked" | "broken" | null,
): string {
  if (reason === "not_sent") {
    return "This was not sent: this browser is signed out of dux. Sign in again, then retry."
  }
  switch (refusal) {
    case "blocked":
      return "dux refused this because it blocks the address this browser connects from, so nothing was done. Whoever runs dux can remove the block, then retry."
    case "broken":
      return "dux refused this because its sign-in is misconfigured, so nothing was done. Whoever runs dux can fix the sign-in settings, then retry."
    case "signed_out":
    case null:
      return "dux refused this because this browser's session ended, so nothing was done. Sign in again, then retry."
  }
}

export function isAuthInterruption(e: unknown): e is AuthInterruptedError {
  return e instanceof AuthInterruptedError
}

// Re-throws auth interruptions inside catch blocks that otherwise wrap fetch errors.
export function rethrowAuthInterruption(e: unknown): void {
  if (isAuthInterruption(e)) throw e
}

// Attaches the acting-page header on writes so the server admits changes to rows this page drives.
function namingThisPage(init: RequestInit): RequestInit {
  if (isRead(init)) return init
  const pages = actingPageIds().join(",")
  const given = init.headers
  // A plain record stays one: callers and their tests read it by key.
  if (given === undefined || !(given instanceof Headers || Array.isArray(given))) {
    return { ...init, headers: { ...given, [PAGE_HEADER]: pages } }
  }
  const headers = new Headers(given)
  headers.set(PAGE_HEADER, pages)
  return { ...init, headers }
}

function isRead(init: RequestInit | undefined): boolean {
  const method = (init?.method ?? "GET").toUpperCase()
  return method === "GET" || method === "HEAD"
}

export async function apiFetch(path: string, init?: RequestInit): Promise<Response> {
  if (authPaused()) throw new AuthInterruptedError("not_sent")
  // A change to a row this page is taking over waits for the claim to land:
  // sent before it, the server would refuse the page that just took over.
  const held = isRead(init) ? null : takeoverRefusalFor(path)
  if (held !== null) {
    const refusal = await held
    // Synthesize a driven-row Response so callers handle takeover refusal like the server's.
    if (refusal !== null) {
      return new Response(refusal, {
        status: ROW_DRIVEN_STATUS,
        headers: { [REASON_HEADER]: "driven" },
      })
    }
    if (authPaused()) throw new AuthInterruptedError("not_sent")
  }
  const sentIn = authEpoch()
  const resp =
    init === undefined
      ? await fetch(apiUrl(path))
      : await fetch(apiUrl(path), namingThisPage(init))
  const current = authEpoch() === sentIn
  if (resp.ok) return resp
  if (resp.status !== 401 && resp.status !== 403 && resp.status !== 503) return resp
  const body = await readErrorBody(resp)
  const reason = resp.headers?.get(REASON_HEADER) ?? null
  if (reason === "auth-required" || isAuthRequired(resp.status, body)) {
    if (current) reportUnauthorized()
    throw new AuthInterruptedError("refused", "signed_out")
  }
  if (resp.status === 401 && reason === null && str(body.json.error) === null) {
    // Every dux 401 carries its code, so one without came from something else:
    // not this browser's session ending. The status route says what it was.
    if (current) reportUnrecognizedRefusal()
    return resp
  }
  if (reason === "blocked" || isBlocked(resp.status, body)) {
    // About the address, not the session, so it holds whichever session asked.
    reportBlocked()
    throw new AuthInterruptedError("refused", "blocked")
  }
  const detail =
    reason === "auth-config-invalid"
      ? (str(body.json.detail) ?? "")
      : brokenDetail(resp.status, body)
  if (detail !== undefined) {
    reportBroken(detail)
    throw new AuthInterruptedError("refused", "broken")
  }
  return resp
}
