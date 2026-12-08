import { type AttachedBlocker, AttachedError, attachedBlockers } from "./attached"
import { type Prose, proseText } from "./prose"
import {
  type Kind,
  type Outcome,
  type Reason,
  type Stopped,
  type Subject,
  type Unanswered,
  bodyOr,
  isUnansweredReason,
  send,
  statedMessage,
  unansweredOutcome,
} from "./reply"

/** What the reader read from a reply that did not succeed. */
export interface AnswerRead {
  kind: Kind | null
  reason: Reason | Unanswered | null
  subject: Subject | null
  stopped: Stopped | null
  /** The request field dux blamed, or null. */
  field: string | null
  /** The operation record the answer names, or null. */
  operation: string | null
  /** dux's own sentence, with its names as chips when dux sent them, or the
   * app's own for a request it could not send; null when the reply carried no
   * sentence or no reply came. */
  said: string | Prose | null
  /** True when no answer says whether the change was made. */
  unsure: boolean
  /** Advisory retry delay in seconds from `Retry-After`, or null. */
  retryAfter?: number | null
}

/** What `outcome` says; `null` is a request that was never sent. */
export function answerRead(outcome: Outcome<unknown> | null): AnswerRead {
  if (outcome === null) {
    return {
      kind: null,
      reason: null,
      subject: null,
      stopped: null,
      field: null,
      operation: null,
      said: null,
      unsure: false,
      retryAfter: null,
    }
  }
  return {
    kind: outcome.kind,
    reason: outcome.reason,
    subject: outcome.subject,
    stopped: outcome.stopped,
    field: outcome.field,
    operation: outcome.operation,
    said: saidIn(outcome),
    unsure: outcome.kind === "no-answer" && outcome.changed === "unknown",
    retryAfter: outcome.retryAfter,
  }
}

function saidIn(outcome: Outcome<unknown>): string | Prose | null {
  if (outcome.reply.status === 0) return null
  const stated = statedMessage(outcome)
  if (stated !== null) return outcome.message === stated ? outcome.prose : stated
  // A plain-text body is the sentence; any other body is data, not words.
  return outcome.reply.text !== "" && outcome.body === undefined ? outcome.prose : null
}

/** The error an API module throws for a reply that did not succeed. `status`
 * is the HTTP status, or 0 when no reply came. */
export class ReplyError extends Error {
  readonly status: number
  readonly kind: Kind | null
  readonly reason: Reason | Unanswered | null
  readonly subject: Subject | null
  readonly stopped: Stopped | null
  readonly field: string | null
  readonly operation: string | null
  readonly said: string | Prose | null
  readonly unsure: boolean
  readonly retryAfter: number | null

  constructor(message: string, status: number, read: AnswerRead) {
    super(message)
    this.name = "ReplyError"
    this.status = status
    this.kind = read.kind
    this.reason = read.reason
    this.subject = read.subject
    this.stopped = read.stopped
    this.field = read.field
    this.operation = read.operation
    this.said = read.said
    this.unsure = read.unsure
    this.retryAfter = read.retryAfter ?? null
  }
}

/** True when the server answered `no-answer`, excluding client-side transport drops. */
export function isServerNoAnswer(error: ReplyError): boolean {
  return error.kind === "no-answer" && !isUnansweredReason(error.reason)
}

/** dux's own sentence (with its names as chips) when `error` carries one,
 * including an attached refusal, else its message or `fallback`. */
export function errorNotice(error: unknown, fallback: string): string | Prose {
  if (error instanceof ReplyError || error instanceof AttachedReplyError) {
    const said = error.said
    if (said !== null) {
      const text = typeof said === "string" ? said : proseText(said)
      if (text.trim() !== "") return said
    }
  }
  if (error instanceof Error && error.message.trim() !== "") return error.message
  return fallback
}

/** An `attached` refusal, with dux's sentence for it. */
export class AttachedReplyError extends AttachedError {
  readonly said: string | Prose | null

  constructor(blockers: AttachedBlocker[], said: string | Prose | null) {
    super(blockers)
    this.said = said
  }
}

/** A change dux took whose record already says it failed. dux also ends the
 * record in a status keyed by `operation`, which a caller that tells this
 * refusal itself leaves untold. */
export class RecordFailedError extends ReplyError {
  readonly operation: string

  constructor(outcome: Outcome<unknown>, operation: string) {
    super(outcome.message, outcome.reply.status, answerRead(outcome))
    this.name = "RecordFailedError"
    this.operation = operation
  }
}

/** The error a refused answer is read as: the record that already failed, the
 * attached device that blocked it, or `toError`, the module's own. */
export function refusedReplyError(
  outcome: Outcome<unknown>,
  toError: (failed: Outcome<unknown>) => Error,
): Error {
  if (outcome.kind === "failed" && outcome.record !== null) {
    return new RecordFailedError(outcome, outcome.record.id)
  }
  const read = answerRead(outcome)
  if (outcome.reason === "attached") {
    const blockers = attachedBlockers(outcome.reply.status, outcome.body)
    if (blockers !== null) return new AttachedReplyError(blockers, read.said)
  }
  return toError(outcome)
}

type RequestErrorFactory = (
  message: string,
  status: number,
  responseText: string,
  read: AnswerRead,
) => Error

interface JsonRequestOptions {
  mapSerializationErrors?: boolean
}

/** Per request: `read` marks a request that changes nothing, whatever its
 * method; every other request is sent as a change. */
export interface RequestOptions {
  read?: boolean
}

// A request whose body could not be written was never sent, so nothing changed.
const UNBUILT =
  "This browser could not put the request together, so it was not sent and nothing changed. Reload the page, then try again."

function serializeJsonBody(body: unknown): string | undefined {
  return body === undefined ? undefined : JSON.stringify(body)
}

/** Serializes `body` as JSON, throwing `onError` with the unbuilt sentence if
 * serialization fails so no request goes out. */
export function serializeJsonBodyOr(
  body: unknown,
  onError: (message: string, read: AnswerRead) => Error,
): string | undefined {
  try {
    return serializeJsonBody(body)
  } catch {
    throw onError(UNBUILT, { ...answerRead(null), said: UNBUILT })
  }
}

function outcomeError(outcome: Outcome<unknown>, createError: RequestErrorFactory): Error {
  // Every guarded route refuses with the same `attached` body, read here once.
  return refusedReplyError(outcome, (failed) => {
    const read = answerRead(failed)
    if (unansweredOutcome(failed)) return createError(failed.message, 0, "", read)
    return createError(failed.message, failed.reply.status, failed.reply.text, read)
  })
}

export function createJsonRequest(
  createError: RequestErrorFactory,
  options: JsonRequestOptions = {},
) {
  const mapSerializationErrors = options.mapSerializationErrors ?? false

  return async function request<T>(
    method: string,
    path: string,
    body?: unknown,
    requestOptions: RequestOptions = {},
  ): Promise<T> {
    const headers: Record<string, string> = {}
    if (body !== undefined) {
      headers["content-type"] = "application/json"
    }

    const payload = mapSerializationErrors
      ? serializeJsonBodyOr(body, (message, read) => createError(message, 0, "", read))
      : serializeJsonBody(body)

    const outcome = await send<T>(method, path, {
      change: requestOptions.read !== true,
      raw: payload,
      headers,
      connection: true,
    })
    return bodyOr(outcome, (failed) => outcomeError(failed, createError))
  }
}
