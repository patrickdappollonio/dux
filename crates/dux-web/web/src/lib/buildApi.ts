// Reads the server's build/run identity (`version` + per-run `process`, since untagged builds
// share `"development"`) and `instance` id (checked separately by `duxInstance.ts`).

import { apiFetch, rethrowAuthInterruption } from "./apiFetch"
import { reconnectAttemptTimeoutMs } from "./connectionTiming"
import { withDeadline } from "./deadline"
import { type Outcome, readReply } from "./reply"

export interface ServerIdentity {
  /** Binary display version ("vX.Y.Z" or "development"). */
  version: string
  /** Per-process run id (moves on rebuild/restart even when version stays "development"). */
  process: string
  /** Instance id preserved across restarts, or null when omitted. */
  instance: string | null
}

/** Reads `/api/v1/build`, returning null on non-2xx, invalid payloads, or network/timeout errors.
 *  Re-throws auth interruptions so callers do not treat a gated read as unknown. */
export async function fetchServerIdentity(): Promise<ServerIdentity | null> {
  try {
    // Deadline covers headers and JSON body so a stalled read resolves as unknown.
    return await withDeadline(reconnectAttemptTimeoutMs(), async (signal) => {
      const resp = await apiFetch("/api/v1/build", {
        credentials: "same-origin",
        cache: "no-store",
        signal,
      })
      return identityOf(await readReply(resp, { change: false }))
    })
  } catch (e) {
    rethrowAuthInterruption(e)
    return null
  }
}

function identityOf(outcome: Outcome<unknown>): ServerIdentity | null {
  const { body } = outcome
  if (!outcome.taken || outcome.reply.bodyError !== null) return null
  if (typeof body !== "object" || body === null) return null
  const { version, process, instance } = body as Partial<ServerIdentity>
  if (typeof version !== "string" || typeof process !== "string") return null
  return { version, process, instance: typeof instance === "string" ? instance : null }
}

/** True when both identities are known and either `version` or `process` differs. */
export function serverChanged(
  baseline: ServerIdentity | null,
  current: ServerIdentity | null,
): boolean {
  if (baseline === null || current === null) return false
  return (
    baseline.version !== current.version || baseline.process !== current.process
  )
}
