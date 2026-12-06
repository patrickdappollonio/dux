// Protected auth routes (logout, password change, warning dismissal) via apiFetch with request deadlines.

import { apiFetch, isAuthInterruption } from "./apiFetch"
import { type ErrorBody, count, isOwnWording, record, refusalSentence, str } from "./authErrors"
import { getConnectionId } from "./connection"
import { reconnectAttemptTimeoutMs } from "./connectionTiming"
import { isDeadline, withDeadline } from "./deadline"
import { type Outcome, readReply } from "./reply"

function connectionIdHeader(): Record<string, string> {
  const id = getConnectionId()
  return id ? { "x-connection-id": id } : {}
}

async function post(path: string, body?: unknown): Promise<Outcome<unknown>> {
  const resp = await withDeadline(reconnectAttemptTimeoutMs(), (signal) =>
    apiFetch(path, {
      method: "POST",
      credentials: "same-origin",
      headers: {
        ...connectionIdHeader(),
        ...(body === undefined ? {} : { "content-type": "application/json" }),
      },
      body: body === undefined ? undefined : JSON.stringify(body),
      signal,
    }),
  )
  return readReply(resp, { change: true })
}

function errorBody(outcome: Outcome<unknown>): ErrorBody {
  return { json: record(outcome.body), text: outcome.reply.text }
}

export type LogoutAnswer =
  | { kind: "ok" }
  /** Auth gate took over (blocked, broken config, or already on a gate page). */
  | { kind: "gate" }
  | { kind: "unreachable"; timedOut: boolean }
  | { kind: "refused"; message: string }

export async function postLogout(): Promise<LogoutAnswer> {
  let outcome: Outcome<unknown>
  try {
    outcome = await post("/api/v1/auth/logout")
  } catch (e) {
    // Already signed out satisfies logout; other auth interruptions belong to the gate.
    if (isAuthInterruption(e)) return e.refusal === "signed_out" ? { kind: "ok" } : { kind: "gate" }
    return { kind: "unreachable", timedOut: isDeadline(e) }
  }
  if (outcome.taken) return { kind: "ok" }
  return {
    kind: "refused",
    message: refusalSentence(outcome.reply.status, errorBody(outcome), "sign out"),
  }
}

export type PasswordAnswer =
  | { kind: "ok" }
  /** Saved to config.toml, but config errors keep the previous password (or none) active. */
  | { kind: "stored_not_in_force"; message: string | null }
  | { kind: "signed_out" }
  | { kind: "unreachable"; timedOut: boolean }
  /** `score` is the server's 0-4 strength result when it sent one. */
  | {
      kind: "refused"
      message: string
      score: number | null
      /** True when message is dux's own wording whose backticks may render as chips. */
      ownWording?: true
    }

export async function postPassword(change: {
  current?: string
  next: string
}): Promise<PasswordAnswer> {
  const body: Record<string, string> = { new: change.next }
  if (change.current !== undefined) body.current = change.current
  let outcome: Outcome<unknown>
  try {
    outcome = await post("/api/v1/auth/password", body)
  } catch (e) {
    if (isAuthInterruption(e)) return { kind: "signed_out" }
    return { kind: "unreachable", timedOut: isDeadline(e) }
  }
  if (outcome.taken) return { kind: "ok" }
  const err = errorBody(outcome)
  if (err.json.error === "password_not_in_force") {
    // Server's problem summary; formatted with its lead-in by storedNotInForceSentence.
    return { kind: "stored_not_in_force", message: str(err.json.message) }
  }
  return {
    kind: "refused",
    message: refusalSentence(
      outcome.reply.status,
      err,
      "change the password",
      outcome.reply.headers?.get("retry-after") ?? null,
    ),
    score: count(err.json.score),
    ...(isOwnWording(err) ? { ownWording: true as const } : {}),
  }
}

export async function postDismissNoAuthWarning(): Promise<void> {
  let outcome: Outcome<unknown>
  try {
    outcome = await post("/api/v1/auth/dismiss-no-auth-warning")
  } catch (e) {
    if (isAuthInterruption(e)) throw e
    throw new Error(
      isDeadline(e)
        ? "dux did not answer in time, so the warning will show again. Try once more."
        : "Could not reach dux, so the warning will show again. Try once more.",
      { cause: e },
    )
  }
  if (!outcome.taken) {
    throw new Error(refusalSentence(outcome.reply.status, errorBody(outcome), "save that choice"))
  }
}
