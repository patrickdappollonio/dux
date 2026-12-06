import { AttachedError, attachedBlockers } from "./attached"
import { type Outcome, bodyOr, send, unansweredOutcome } from "./reply"

type RequestErrorFactory = (
  message: string,
  status: number,
  responseText: string,
  outcome: Outcome<unknown> | null,
) => Error

interface JsonRequestOptions {
  mapSerializationErrors?: boolean
}

/** Per request: `read` marks a request that changes nothing, whatever its
 * method; every other request is sent as a change. */
export interface RequestOptions {
  read?: boolean
}

function serializeJsonBody(body: unknown): string | undefined {
  return body === undefined ? undefined : JSON.stringify(body)
}

function outcomeError(outcome: Outcome<unknown>, createError: RequestErrorFactory): Error {
  // Every guarded route refuses with the same `attached` body, read here once.
  if (outcome.reason === "attached") {
    const blockers = attachedBlockers(outcome.reply.status, outcome.body)
    if (blockers !== null) return new AttachedError(blockers)
  }
  if (unansweredOutcome(outcome)) return createError(outcome.message, 0, "", outcome)
  return createError(outcome.message, outcome.reply.status, outcome.reply.text, outcome)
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

    let payload: string | undefined
    if (mapSerializationErrors) {
      try {
        payload = serializeJsonBody(body)
      } catch {
        throw createError("Could not reach the server.", 0, "", null)
      }
    } else {
      payload = serializeJsonBody(body)
    }

    const outcome = await send<T>(method, path, {
      change: requestOptions.read !== true,
      raw: payload,
      headers,
      connection: true,
    })
    return bodyOr(outcome, (failed) => outcomeError(failed, createError))
  }
}
