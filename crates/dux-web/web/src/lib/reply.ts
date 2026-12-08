// The one reader of dux's replies. Every API module sends through `send` (or
// reads a reply it fetched itself with `readReply`) and turns the `Outcome`
// into what its callers expect; none decides from a status, a body or a header
// on its own what a failed reply means.
//
// A reply that names its reason in `x-dux-reason` is read by that reason, whose
// kind `crates/dux-core/tests/fixtures/answer_reasons.json` fixes. A reply
// without one is read from the forms routes still answer in: the
// `x-dux-failure` header, the JSON codes, a 202 with a sentence, and the bare
// status.

import { REASON_HEADER, apiFetch, isAuthInterruption } from "./apiFetch"
import { stampConnectionId } from "./connection"
import { type Prose, wireProse } from "./prose"

export type Reason =
  | "invalid"
  | "auth-required"
  | "wrong-password"
  | "blocked"
  | "forbidden"
  | "unknown"
  | "in-the-way"
  | "create-in-flight"
  | "changed"
  | "attached"
  | "existing-branch"
  | "too-large"
  | "refused"
  | "unmappable"
  | "driven"
  | "rate-limited"
  | "failed"
  | "half-saved"
  | "not-sent"
  | "no-answer"
  | "at-capacity"
  | "unavailable"
  | "auth-config-invalid"

/** The kinds a reply that is not a success reads as. `auth` is the sign-in
 * gate's, never a dialog's. */
export type FailureKind =
  | "partly-done"
  | "try-again"
  | "wrong"
  | "driven"
  | "failed"
  | "no-answer"
  | "auth"

export type Kind = "done" | "running" | FailureKind

export const REASON_KINDS: Readonly<Record<Reason, FailureKind>> = {
  invalid: "wrong",
  "auth-required": "auth",
  "wrong-password": "wrong",
  blocked: "auth",
  forbidden: "wrong",
  unknown: "wrong",
  "in-the-way": "try-again",
  "create-in-flight": "try-again",
  changed: "try-again",
  attached: "try-again",
  "existing-branch": "try-again",
  "too-large": "wrong",
  refused: "wrong",
  unmappable: "wrong",
  driven: "driven",
  "rate-limited": "try-again",
  failed: "failed",
  "half-saved": "failed",
  "not-sent": "no-answer",
  "no-answer": "no-answer",
  "at-capacity": "no-answer",
  unavailable: "no-answer",
  "auth-config-invalid": "auth",
}

export const SUBJECTS = [
  "session",
  "project",
  "tab",
  "terminal",
  "terminal-row",
  "operation",
  "macro",
  "env-var",
  "pull-request",
  "worktree",
  "folder",
  "file",
  "startup-log",
  "release-notes",
  "server-log",
  "route",
  "list",
  "set",
  "config-file",
  "password",
  "paths",
] as const

export type Subject = (typeof SUBJECTS)[number]

/** Why no reply came: the client's own deadline passed, the network failed,
 * the caller cancelled the request, or the body could not be written so the
 * request was never sent. */
export type Unanswered = "timeout" | "network" | "aborted" | "unbuilt"

export interface Stopped {
  field: string | null
  done: string[]
  notTried: string[]
}

/** An operation record, as `GET /api/v1/operations/{id}` and a 202 hold it. */
export interface OperationRecord {
  id: string
  state: string
  kind?: string
  message?: string
  segments?: unknown
  created?: string[]
  removed?: string[]
}

/** The facts of the reply itself, the same for every kind. */
export interface Reply {
  /** The HTTP status, or 0 when no reply came. */
  status: number
  /** The body as read, trimmed; empty when there was none or it was not read. */
  text: string
  /** Why the body could not be read or parsed as JSON, or null. */
  bodyError: unknown
  headers: { get(name: string): string | null } | null
}

interface Common {
  /** True when the server took the request (a 2xx), whatever came of it. */
  taken: boolean
  /** The parsed JSON body, or undefined. */
  body: unknown
  reply: Reply
  /** What the reply says, as plain text. */
  message: string
  /** The same sentence with its names as chips when the server sent them. */
  prose: string | Prose
  operation: string | null
  record: OperationRecord | null
  stopped: Stopped | null
  field: string | null
  subject: Subject | null
  retryAfter: number | null
}

export type Outcome<T = unknown> =
  | (Common & { kind: "done"; body: T; reason: null })
  | (Common & {
      kind: "running"
      reason: null
      /** True when dux states, in `x-dux-accepted: without-record`, that it
       * took the change but has no operation record of it, so how the change
       * ends is unknown. */
      withoutRecord: boolean
    })
  | (Common & {
      kind: Exclude<FailureKind, "no-answer">
      reason: Reason | null
    })
  | (Common & {
      kind: "no-answer"
      reason: Reason | Unanswered | null
      /** Whether the change may have been made: "no" when the server says it
       * was not, or the request was a read. */
      changed: "no" | "unknown"
      /** The rejection when no reply came. */
      cause: unknown
    })

const LEGACY_FAILURE_HEADER = "x-dux-failure"
const SUBJECT_HEADER = "x-dux-subject"
const FIELD_HEADER = "x-dux-field"
const DONE_HEADER = "x-dux-done"
const NOT_TRIED_HEADER = "x-dux-not-tried"
const OPERATION_HEADER = "x-dux-operation"
const ACCEPTED_HEADER = "x-dux-accepted"
const ACCEPTED_WITHOUT_RECORD = "without-record"

/** A client deadline of none: the request waits as long as the server takes. */
export const NO_TIMEOUT = 0

const REASONS = new Set(Object.keys(REASON_KINDS))
const SUBJECT_SET = new Set<string>(SUBJECTS)

function isReason(value: string | null): value is Reason {
  return value !== null && REASONS.has(value)
}

function isSubject(value: string | null): value is Subject {
  return value !== null && SUBJECT_SET.has(value)
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function isOperationRecord(value: unknown): value is OperationRecord {
  return isRecord(value) && typeof value.id === "string" && typeof value.state === "string"
}

function header(reply: Reply, name: string): string | null {
  const value = reply.headers?.get(name) ?? null
  return value === null || value.trim() === "" ? null : value.trim()
}

function list(value: string | null): string[] {
  if (value === null) return []
  return value
    .split(",")
    .map((part) => part.trim())
    .filter((part) => part !== "")
}

function seconds(raw: string | null): number | null {
  if (raw === null) return null
  const n = Number(raw)
  return Number.isFinite(n) && n >= 0 ? n : null
}

function stoppedOf(reply: Reply): Stopped | null {
  const field = header(reply, FIELD_HEADER)
  const done = list(header(reply, DONE_HEADER))
  const notTried = list(header(reply, NOT_TRIED_HEADER))
  if (field === null && done.length === 0 && notTried.length === 0) return null
  return { field, done, notTried }
}

type Readable = Pick<Response, "status" | "ok"> &
  Partial<Pick<Response, "text" | "json" | "headers">>

interface ReadBody {
  text: string
  json: unknown
  error: unknown
}

/** The `json` of a reply read as JSON: a success, as the server writes it. A
 * 202 may hold a sentence, so it is read as text, as is a failure. */
function jsonReader(resp: Readable): (() => Promise<unknown>) | null {
  if (resp.ok !== true || resp.status === 202 || resp.status === 204) return null
  return typeof resp.json === "function" ? resp.json.bind(resp) : null
}

/** Reads a body that `jsonReader` leaves as text. */
async function readBody(resp: Readable, success: boolean): Promise<ReadBody> {
  if (typeof resp.text !== "function") return { text: "", json: undefined, error: null }
  let raw: string
  try {
    raw = await resp.text()
  } catch (error) {
    return { text: "", json: undefined, error }
  }
  const text = raw.trim()
  if (text === "") return { text, json: undefined, error: null }
  try {
    return { text, json: JSON.parse(text), error: null }
  } catch (error) {
    // A failure's body is often a plain sentence; only a success owes JSON.
    return { text, json: undefined, error: success ? error : null }
  }
}

function fallbackSentence(status: number): string {
  return `request failed (${String(status)})`
}

function base(reply: Reply, body: unknown, taken: boolean): Common {
  return {
    taken,
    body,
    reply,
    message: reply.text,
    prose: reply.text,
    operation: header(reply, OPERATION_HEADER),
    record: null,
    stopped: stoppedOf(reply),
    field: header(reply, FIELD_HEADER),
    subject: null,
    retryAfter: seconds(header(reply, "retry-after")),
  }
}

/** The sentence of a taken reply: its JSON body's `message`, or a plain-text
 * body; a JSON body without one is data, never the sentence. */
function takenSentence(common: Common, body: unknown): Pick<Common, "message" | "prose"> {
  if (isRecord(body) && typeof body.message === "string") {
    return { message: body.message, prose: wireProse(body.message, body.segments) }
  }
  const message = body === undefined ? common.reply.text : ""
  return { message, prose: message }
}

/** The outcome a record states: succeeded is done, running or unknown still
 * runs, partial is partly done, failed is failed. */
function byRecord(common: Common, record: OperationRecord): Outcome {
  const message = typeof record.message === "string" ? record.message : ""
  const withRecord: Common = {
    ...common,
    record,
    operation: record.id,
    message,
    prose: wireProse(message, record.segments),
  }
  switch (record.state) {
    case "succeeded":
      return { ...withRecord, kind: "done", reason: null }
    case "partial":
      return { ...withRecord, kind: "partly-done", reason: null }
    case "failed":
      return { ...withRecord, kind: "failed", reason: null }
    default:
      return { ...withRecord, kind: "running", reason: null, withoutRecord: false }
  }
}

function successOutcome(reply: Reply, body: unknown): Outcome {
  const outcome = byStatus(base(reply, body, true), body)
  const skipped = (outcome.stopped?.notTried.length ?? 0) > 0
  if (skipped && (outcome.kind === "done" || outcome.kind === "running")) {
    return { ...outcome, kind: "partly-done", reason: null }
  }
  return outcome
}

function byStatus(common: Common, body: unknown): Outcome {
  if (common.reply.status !== 202) {
    return { ...common, ...takenSentence(common, body), kind: "done", reason: null }
  }
  if (isOperationRecord(body)) return byRecord(common, body)
  return {
    ...common,
    ...takenSentence(common, body),
    kind: "running",
    reason: null,
    withoutRecord: header(common.reply, ACCEPTED_HEADER) === ACCEPTED_WITHOUT_RECORD,
  }
}

function noAnswerChange(reason: Reason | null, change: boolean): "no" | "unknown" {
  if (!change) return "no"
  if (reason === "no-answer") return "unknown"
  if (reason === null) return "unknown"
  return "no"
}

function failure(
  common: Common,
  kind: FailureKind,
  reason: Reason | null,
  change: boolean,
): Outcome {
  if (kind === "no-answer") {
    return {
      ...common,
      kind,
      reason,
      changed: noAnswerChange(reason, change),
      cause: null,
    }
  }
  return { ...common, kind, reason }
}

/** The sentence of an answer that names its reason: the envelope's or the auth
 * JSON's `message`, or a plain-text body (a 423's sentence). */
function statedSentence(common: Common, body: unknown): Pick<Common, "message" | "prose"> {
  if (isRecord(body) && typeof body.message === "string") {
    return { message: body.message, prose: wireProse(body.message, body.segments) }
  }
  const text = common.reply.text
  const message = text !== "" && body === undefined ? text : fallbackSentence(common.reply.status)
  return { message, prose: message }
}

// Maps, so a token that names an object's own property (`constructor`) finds nothing.
const LEGACY_FAILURES: ReadonlyMap<string, Reason> = new Map<string, Reason>([
  ["refused", "refused"],
  ["half-saved", "half-saved"],
  ["no-answer", "no-answer"],
  ["not-sent", "not-sent"],
  ["in-the-way", "in-the-way"],
])

const LEGACY_CODES: ReadonlyMap<string, { reason: Reason; subject: Subject | null }> = new Map<
  string,
  { reason: Reason; subject: Subject | null }
>([
  ["changed", { reason: "changed", subject: null }],
  ["config_changed", { reason: "changed", subject: "config-file" }],
  ["attached", { reason: "attached", subject: null }],
  ["unknown_operation", { reason: "unknown", subject: "operation" }],
  ["not_found", { reason: "unknown", subject: "route" }],
  ["unmappable", { reason: "unmappable", subject: null }],
  ["auth_required", { reason: "auth-required", subject: null }],
  ["blocked", { reason: "blocked", subject: null }],
  ["auth_config_invalid", { reason: "auth-config-invalid", subject: null }],
  ["wrong_password", { reason: "wrong-password", subject: null }],
  ["rate_limited", { reason: "rate-limited", subject: null }],
])

/** The reason an older answer gives by its header or its JSON body, if any. */
function legacyReason(
  reply: Reply,
  body: unknown,
): { reason: Reason; subject: Subject | null } | null {
  const stated = header(reply, LEGACY_FAILURE_HEADER)
  const failure = stated === null ? undefined : LEGACY_FAILURES.get(stated)
  if (failure !== undefined) return { reason: failure, subject: null }
  if (!isRecord(body)) return null
  const code = typeof body.error === "string" ? LEGACY_CODES.get(body.error) : undefined
  if (code !== undefined) return code
  if (reply.status === 409 && isRecord(body.existing_branch)) {
    return { reason: "existing-branch", subject: null }
  }
  if (reply.status === 409 && "deleted" in body) {
    return { reason: "changed", subject: "file" }
  }
  if (reply.status === 409 && typeof body.operation === "string") {
    return { reason: "create-in-flight", subject: null }
  }
  return null
}

/** The sentence of an answer that names no reason: its JSON body's `message`,
 * or a plain-text body; a JSON body without one is data, never the sentence. */
function olderSentence(reply: Reply, body: unknown): string {
  if (isRecord(body) && typeof body.message === "string") return body.message
  if (reply.text === "" || body !== undefined) return fallbackSentence(reply.status)
  return reply.text
}

/** The kind an answer with no reason gets from its status alone. */
function statusKind(status: number): FailureKind {
  if (status === 409 || status === 429) return "try-again"
  if (status === 423) return "driven"
  if (status >= 500) return "no-answer"
  return "wrong"
}

function failedOutcome(reply: Reply, body: unknown, change: boolean): Outcome {
  const common = base(reply, body, false)
  const sentence = olderSentence(reply, body)
  const stated = header(reply, REASON_HEADER)
  if (isReason(stated)) {
    const subjectHeader = header(reply, SUBJECT_HEADER)
    const said: Common = {
      ...common,
      ...statedSentence(common, body),
      subject: isSubject(subjectHeader) ? subjectHeader : null,
    }
    const done = said.stopped?.done ?? []
    const kind = done.length > 0 ? "partly-done" : REASON_KINDS[stated]
    return failure(said, kind, stated, change)
  }
  const said: Common = { ...common, message: sentence, prose: sentence }
  const legacy = legacyReason(reply, body)
  const done = said.stopped?.done ?? []
  if (legacy !== null) {
    const kind = done.length > 0 ? "partly-done" : REASON_KINDS[legacy.reason]
    return failure({ ...said, subject: legacy.subject }, kind, legacy.reason, change)
  }
  if (done.length > 0) return failure(said, "partly-done", null, change)
  return failure(said, statusKind(reply.status), STATUS_REASONS[reply.status] ?? null, change)
}

/** The statuses only one reason answers with: a row another device drives,
 * and too many sign-in attempts. */
const STATUS_REASONS: Readonly<Partial<Record<number, Reason>>> = {
  423: "driven",
  429: "rate-limited",
}

/** Reads one reply into its outcome. `change` says whether the request could
 * have changed something, which decides what an unknown end means. */
export async function readReply<T = unknown>(
  resp: Readable,
  options: { change: boolean },
): Promise<Outcome<T>> {
  return outcomeOf<T>(resp, await bodyOf(resp), options.change)
}

const NO_BODY: ReadBody = { text: "", json: undefined, error: null }

async function bodyOf(resp: Readable): Promise<ReadBody> {
  if (resp.status === 204) return NO_BODY
  const json = jsonReader(resp)
  if (json === null) return readBody(resp, resp.ok === true)
  try {
    return { text: "", json: await json(), error: null }
  } catch (error) {
    return { text: "", json: undefined, error }
  }
}

function outcomeOf<T>(resp: Readable, read: ReadBody, change: boolean): Outcome<T> {
  const headers =
    resp.headers !== undefined && typeof resp.headers.get === "function" ? resp.headers : null
  const reply: Reply = { status: resp.status, text: read.text, bodyError: read.error, headers }
  const outcome =
    resp.ok === true ? successOutcome(reply, read.json) : failedOutcome(reply, read.json, change)
  return outcome as Outcome<T>
}

/** The outcome of a request no reply came back for. */
export function unanswered(
  why: Unanswered,
  cause: unknown,
  options: { change: boolean; timeoutMs?: number },
): Outcome<never> {
  const message = unansweredSentence(why, options)
  return {
    kind: "no-answer",
    reason: why,
    changed: options.change && why !== "aborted" && why !== "unbuilt" ? "unknown" : "no",
    cause,
    taken: false,
    body: undefined,
    reply: { status: 0, text: "", bodyError: null, headers: null },
    message,
    prose: message,
    operation: null,
    record: null,
    stopped: null,
    field: null,
    subject: null,
    retryAfter: null,
  }
}

function unansweredSentence(
  why: Unanswered,
  options: { change: boolean; timeoutMs?: number },
): string {
  if (why === "network") return "Could not reach the server."
  if (why === "aborted") return "The request was cancelled before the server answered."
  if (why === "unbuilt") {
    return "This browser could not put the request together, so it was not sent and nothing changed. Reload the page, then try again."
  }
  const after = String(Math.round((options.timeoutMs ?? 0) / 1000))
  return options.change
    ? `The server did not answer within ${after} seconds, so it is not known whether this was done. Look before trying it again.`
    : `The server did not answer within ${after} seconds. Try again in a moment.`
}

export interface SendOptions {
  /** Whether the request may change something. The caller says so, since some
   * reads are sent with POST; it decides what a timeout means. */
  change: boolean
  /** A JSON body; left out, no body and no content type are sent. */
  json?: unknown
  /** A body sent as it is, with its own content type in `headers`. */
  raw?: BodyInit
  headers?: Record<string, string>
  /** Stamps this page's connection id, so the server routes the status back here. */
  connection?: boolean
  /** The client's own deadline, covering the reply's body too; left out, or
   * `NO_TIMEOUT`, the request waits as long as the server takes. */
  timeoutMs?: number
  /** The caller's cancellation. */
  signal?: AbortSignal
}

/** Sends one request to dux and reads its reply. Never rejects, except with
 * `AuthInterruptedError` when the sign-in gate stops the request. A JSON body
 * that cannot be written resolves as an `unbuilt` no-answer without sending. */
export async function send<T = unknown>(
  method: string,
  path: string,
  options: SendOptions,
): Promise<Outcome<T>> {
  const { change } = options
  const timeoutMs = options.timeoutMs ?? NO_TIMEOUT
  const headers: Record<string, string> = { ...options.headers }
  if (options.connection) stampConnectionId(headers)
  let body: BodyInit | undefined = options.raw
  if (options.json !== undefined) {
    headers["content-type"] = "application/json"
    try {
      body = JSON.stringify(options.json)
    } catch (e) {
      return unanswered("unbuilt", e, { change })
    }
  }
  const controller = new AbortController()
  let timedOut = false
  const timer =
    timeoutMs > 0
      ? setTimeout(() => {
          timedOut = true
          controller.abort()
        }, timeoutMs)
      : undefined
  const forward = () => controller.abort()
  if (options.signal?.aborted) controller.abort()
  else options.signal?.addEventListener("abort", forward)
  const stopped = (cause: unknown): Outcome<T> => {
    if (timedOut) return unanswered("timeout", cause, { change, timeoutMs })
    if (options.signal?.aborted) return unanswered("aborted", cause, { change })
    return unanswered("network", cause, { change })
  }
  const init: RequestInit = {
    method,
    credentials: "same-origin",
    headers,
    signal: controller.signal,
  }
  if (body !== undefined) init.body = body
  try {
    let resp: Response
    try {
      resp = await apiFetch(path, init)
    } catch (e) {
      if (isAuthInterruption(e)) throw e
      return stopped(e)
    }
    const outcome = await readReply<T>(resp, { change })
    if (outcome.reply.bodyError !== null && controller.signal.aborted) {
      return stopped(outcome.reply.bodyError)
    }
    return outcome
  } finally {
    clearTimeout(timer)
    options.signal?.removeEventListener("abort", forward)
  }
}

/** What a caller of an API module gets from an outcome: the body of any reply
 * the server took, whatever came of the change it took, or else the error
 * `toError` builds from the outcome. */
export function bodyOr<T>(outcome: Outcome<T>, toError: (failed: Outcome<T>) => Error): T {
  if (outcome.taken) return outcome.body as T
  throw toError(outcome)
}

/** As `bodyOr`, for a caller that reads the body as JSON: a taken reply whose
 * body could not be read or parsed throws why. */
export function jsonBodyOr<T>(outcome: Outcome<T>, toError: (failed: Outcome<T>) => Error): T {
  const body = bodyOr(outcome, toError)
  if (outcome.reply.bodyError !== null) throw outcome.reply.bodyError
  return body
}

/** The sentence a JSON body states in its `message`, or null. */
export function statedMessage(outcome: Outcome<unknown>): string | null {
  const { body } = outcome
  return isRecord(body) && typeof body.message === "string" ? body.message : null
}

/** The error an API module throws for a reply that did not succeed, when it has
 * no error type of its own: the reply's sentence, and the rejection when no
 * reply came. */
export function plainError(outcome: Outcome<unknown>): Error {
  return unansweredOutcome(outcome)
    ? new Error(outcome.message, { cause: outcome.kind === "no-answer" ? outcome.cause : undefined })
    : new Error(outcome.message)
}

/** What a create or an add dux took says when dux answers it: `made` when the
 * answer is the thing itself or a record that already ended well; `running`
 * while its record runs; `ended` when its record already ended without wholly
 * making it, which dux's status tells; `unrecorded` when dux took it without a
 * record, which `said` tells. `operation` is the record's id when dux named one. */
export type Accepted =
  | { kind: "made" | "running" | "ended"; operation: string | null }
  | { kind: "unrecorded"; said: string }

/** Reads a create's or an add's reply: `Accepted` for one dux took and whose
 * record has not failed; any other reply throws what `toError` builds from it. */
export function acceptedOr(
  outcome: Outcome<unknown>,
  toError: (failed: Outcome<unknown>) => Error,
): Accepted {
  if (!outcome.taken) throw toError(outcome)
  const { operation } = outcome
  switch (outcome.kind) {
    case "done":
      return { kind: "made", operation }
    case "running":
      return outcome.withoutRecord
        ? { kind: "unrecorded", said: statedMessage(outcome) ?? outcome.message }
        : { kind: "running", operation }
    case "partly-done":
      return { kind: "ended", operation }
    default:
      throw toError(outcome)
  }
}

/** True when no reply came back at all. */
export function unansweredOutcome(outcome: Outcome<unknown>): boolean {
  return outcome.kind === "no-answer" && outcome.reply.status === 0
}

/** True when no reply came, whatever the reason: the request timed out, the
 * network failed, the caller cancelled it, or it was never sent. */
export function isUnansweredReason(reason: Reason | Unanswered | null): reason is Unanswered {
  return reason === "timeout" || reason === "network" || reason === "aborted" || reason === "unbuilt"
}
