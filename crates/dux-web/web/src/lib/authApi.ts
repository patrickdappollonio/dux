// Public auth routes (status and login); deliberately use plain `fetch` rather than `apiFetch`
// because they run while signed out and a login 401 means wrong password, not session expiry.

import { apiUrl } from "./apiBase"
import {
  count,
  limitedFrom,
  record,
  refusalSentence,
  retryAfterSeconds,
  str,
} from "./authErrors"
import { reconnectAttemptTimeoutMs } from "./connectionTiming"
import { isDeadline, withDeadline } from "./deadline"
import { type Outcome, readReply } from "./reply"

export { retryAfterSeconds }

/** Normalized GET /api/v1/auth/status payload (missing booleans default false; unknown transport/minimums stay null). */
export interface AuthStatus {
  password_set: boolean
  required_here: boolean
  signed_in: boolean
  /** How the server classed this connection; shown, never decided on. */
  client_class: string | null
  transport_encrypted: boolean | null
  no_auth_warning: boolean
  weak_password: boolean
  can_set_first_password: boolean
  /** Null when auth is healthy; otherwise the server's error detail (empty string
   *  when omitted for non-local/non-tailnet callers). */
  auth_broken: string | null
  minimum_password_length: number | null
  minimum_password_score: number | null
  /** Reason a loopback client is treated as network (backticked setting names for
   *  the chip renderer), or null when not applicable. */
  required_reason: string | null
  /** Stable instance id across restarts (duxInstance.ts), or null from older servers. */
  instance: string | null
}

function flag(v: unknown): boolean {
  return v === true
}

export function normalizeAuthStatus(raw: unknown): AuthStatus {
  const r = record(raw)
  const broken = r.auth_broken
  return {
    password_set: flag(r.password_set),
    required_here: flag(r.required_here),
    signed_in: flag(r.signed_in),
    client_class: typeof r.client_class === "string" ? r.client_class : null,
    transport_encrypted:
      typeof r.transport_encrypted === "boolean" ? r.transport_encrypted : null,
    no_auth_warning: flag(r.no_auth_warning),
    weak_password: flag(r.weak_password),
    can_set_first_password: flag(r.can_set_first_password),
    auth_broken:
      typeof broken === "string" && broken !== ""
        ? broken
        : broken === true
          ? ""
          : null,
    minimum_password_length: count(r.minimum_password_length),
    minimum_password_score: count(r.minimum_password_score),
    required_reason: str(r.required_reason),
    instance: str(r.instance),
  }
}

// Every dux status payload includes the three sign-in flags; instance may be absent on older builds.
function isStatusDocument(raw: unknown): boolean {
  const r = record(raw)
  return (
    typeof r.password_set === "boolean" &&
    typeof r.required_here === "boolean" &&
    typeof r.signed_in === "boolean"
  )
}

// Statuses a working dux never returns on the public status route; transient 5xx/408/429/403 stay unknown.
function foreignRefusal(status: number): boolean {
  return status === 401 || status === 404 || status === 405
}

export type StatusAnswer =
  | { kind: "status"; status: AuthStatus }
  | { kind: "blocked" }
  | { kind: "broken"; detail: string }
  /** The server answered, but not with the document (an older server). */
  | { kind: "unknown" }
  /** Something that is not dux answered (see `foreignRefusal`). */
  | { kind: "not_dux" }
  /** No answer at all: the network failed, or the deadline passed. */
  | { kind: "unreachable"; timedOut: boolean }

export async function fetchAuthStatus(): Promise<StatusAnswer> {
  // Deadline covers headers and body read together so a stalled body cannot hang callers.
  try {
    return await withDeadline(reconnectAttemptTimeoutMs(), readAuthStatus)
  } catch (e) {
    return { kind: "unreachable", timedOut: isDeadline(e) }
  }
}

/** The sign-in gate's two answers that are about this place, not this request. */
function gateAnswer(outcome: Outcome<unknown>): StatusAnswer | null {
  if (outcome.reason === "blocked") return { kind: "blocked" }
  if (outcome.reason === "auth-config-invalid") {
    return { kind: "broken", detail: str(record(outcome.body).detail) ?? "" }
  }
  return null
}

async function readAuthStatus(signal: AbortSignal): Promise<StatusAnswer> {
  const resp = await fetch(apiUrl("/api/v1/auth/status"), {
    credentials: "same-origin",
    cache: "no-store",
    signal,
  })
  return statusAnswer(await readReply(resp, { change: false }))
}

function statusAnswer(outcome: Outcome<unknown>): StatusAnswer {
  const { status, bodyError } = outcome.reply
  if (!outcome.taken) {
    const gate = gateAnswer(outcome)
    if (gate !== null) return gate
    // A refusal that names its reason or carries a JSON code is dux's own, whatever its status.
    const coded = outcome.reason !== null || str(record(outcome.body).error) !== null
    if (!foreignRefusal(status) || coded) return { kind: "unknown" }
    // Only an answer read whole is evidence; one cut mid-read stays unknown.
    return bodyError !== null ? { kind: "unknown" } : { kind: "not_dux" }
  }
  // Only a complete non-JSON 200 (SyntaxError) proves a foreign server; mid-read cuts stay unknown.
  if (status !== 200) return { kind: "unknown" }
  if (bodyError !== null) {
    return bodyError instanceof SyntaxError ? { kind: "not_dux" } : { kind: "unknown" }
  }
  if (!isStatusDocument(outcome.body)) return { kind: "not_dux" }
  return { kind: "status", status: normalizeAuthStatus(outcome.body) }
}

export type LoginAnswer =
  | { kind: "ok" }
  | { kind: "wrong" }
  | { kind: "rate_limited"; retryAfterSeconds: number | null; from: string | null }
  | { kind: "blocked" }
  | { kind: "broken"; detail: string }
  | { kind: "unreachable"; timedOut: boolean }
  | { kind: "refused"; message: string }

export async function postLogin(password: string): Promise<LoginAnswer> {
  let resp: Response
  try {
    resp = await withDeadline(reconnectAttemptTimeoutMs(), (signal) =>
      fetch(apiUrl("/api/v1/auth/login"), {
        method: "POST",
        credentials: "same-origin",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ password }),
        signal,
      }),
    )
  } catch (e) {
    return { kind: "unreachable", timedOut: isDeadline(e) }
  }
  const outcome = await readReply(resp, { change: true })
  if (outcome.taken) return { kind: "ok" }
  const { status } = outcome.reply
  const body = { json: record(outcome.body), text: outcome.reply.text }
  // Every 401 from the sign-in route means the password did not sign in.
  if (status === 401) return { kind: "wrong" }
  if (outcome.reason === "rate-limited") {
    return {
      kind: "rate_limited",
      retryAfterSeconds: retryAfterSeconds(
        outcome.reply.headers?.get("retry-after") ?? null,
        body.json,
        Date.now(),
      ),
      from: limitedFrom(body.json),
    }
  }
  const gate = gateAnswer(outcome)
  if (gate !== null) return gate as LoginAnswer
  return { kind: "refused", message: refusalSentence(status, body, "sign in") }
}
