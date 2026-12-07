// REST client for terminal lifecycle (PTY bytes use the dedicated socket).

import { attachedBlockers, forceConnectedQuery } from "./attached"
import { RecordFailedError } from "./configApi"
import {
  type AnswerRead,
  AttachedReplyError,
  ReplyError,
  answerRead,
  createJsonRequest,
} from "./jsonRequest"
import { type Accepted, type Outcome, acceptedOr, send, unansweredOutcome } from "./reply"

export class TerminalsApiError extends ReplyError {
  constructor(message: string, status: number, read: AnswerRead) {
    super(message, status, read)
    this.name = "TerminalsApiError"
  }
}

// `row_id` is set only for project and standalone terminals.
export interface CreatedTerminal {
  terminal_id: string
  label: string
  row_id?: string
}

const request = createJsonRequest(
  (message, status, _responseText, read) => new TerminalsApiError(message, status, read),
  { mapSerializationErrors: true },
)

/** The error a close's reply is read as when dux did not take it, or took it
 * under a record that has already failed. */
function closeError(outcome: Outcome<unknown>): Error {
  if (outcome.kind === "failed" && outcome.record !== null) {
    return new RecordFailedError(outcome, outcome.record.id)
  }
  const read = answerRead(outcome)
  if (outcome.reason === "attached") {
    const blockers = attachedBlockers(outcome.reply.status, outcome.body)
    if (blockers !== null) return new AttachedReplyError(blockers, read.said)
  }
  return new TerminalsApiError(outcome.message, unansweredOutcome(outcome) ? 0 : outcome.reply.status, read)
}

/** Sends a close dux answers with what it did or the record that follows it,
 * whose end dux's status tells. */
async function close(path: string): Promise<Accepted> {
  return acceptedOr(await send("DELETE", path, { change: true, connection: true }), closeError)
}

export const terminalsApi = {
  // Live terminal list; unlike the cached workspace document, includes terminals
  // whose create has just answered.
  list: () =>
    request<{ id: string }[]>("GET", "/api/v1/terminals", undefined, { read: true }),
  create: (sessionId: string) =>
    request<CreatedTerminal>(
      "POST",
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/terminals`,
    ),
  remove: (sessionId: string, terminalId: string, accepted: readonly string[] | null = null) =>
    close(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/terminals/${encodeURIComponent(terminalId)}` +
        forceConnectedQuery(accepted, true),
    ),
  createForProject: (projectId: string) =>
    request<CreatedTerminal>(
      "POST",
      `/api/v1/projects/${encodeURIComponent(projectId)}/terminals`,
    ),
  removeForProject: (projectId: string, terminalId: string, accepted: readonly string[] | null = null) =>
    close(
      `/api/v1/projects/${encodeURIComponent(projectId)}/terminals/${encodeURIComponent(terminalId)}` +
        forceConnectedQuery(accepted, true),
    ),
  createStandalone: () =>
    request<CreatedTerminal>("POST", "/api/v1/terminals"),
  removeStandalone: (terminalId: string, accepted: readonly string[] | null = null) =>
    close(
      `/api/v1/terminals/${encodeURIComponent(terminalId)}` + forceConnectedQuery(accepted, true),
    ),
  addRowTab: (rowId: string) =>
    request<CreatedTerminal>(
      "POST",
      `/api/v1/terminal-rows/${encodeURIComponent(rowId)}/terminals`,
    ),
  // `terminalIds` must be the exact set of the row's tabs; answers the lowest
  // workspace revision certain to show the new order.
  reorderRow: (rowId: string, terminalIds: string[]) =>
    request<{ min_workspace_rev?: number } | undefined>(
      "POST",
      `/api/v1/terminal-rows/${encodeURIComponent(rowId)}/reorder`,
      { terminal_ids: terminalIds },
    ),
  removeRow: (rowId: string, accepted: readonly string[] | null = null) =>
    close(
      `/api/v1/terminal-rows/${encodeURIComponent(rowId)}` + forceConnectedQuery(accepted, true),
    ),
  // Global runtime-only order (resets on restart); `terminalIds` must be a strict
  // permutation of all current terminal ids or the server rejects it.
  reorder: (terminalIds: string[]) =>
    request<void>("POST", "/api/v1/terminals/reorder", {
      terminal_ids: terminalIds,
    }),
  // Runtime-only placement of a project/standalone row after `afterAgent` (`null`
  // for first); the server refuses session-owned terminals.
  place: (terminalId: string, afterAgent: string | null) =>
    request<void>("POST", "/api/v1/terminals/place", {
      terminal_id: terminalId,
      after_agent: afterAgent,
    }),
}
