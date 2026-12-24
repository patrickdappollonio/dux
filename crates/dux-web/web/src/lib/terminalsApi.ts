// REST client for terminal lifecycle (PTY bytes use the dedicated socket).

import { closeQuery } from "./attached"
import { type AnswerRead, ReplyError, createJsonRequest, refusalAs } from "./jsonRequest"
import { type Accepted, acceptedOr, send } from "./reply"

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
)

/** The error a close's reply is read as when dux did not take it, or took it
 * under a record that has already failed. */
const closeError = refusalAs(
  (message, status, read) => new TerminalsApiError(message, status, read),
)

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
  // Every close of a terminal or row already closing force-stops it with
  // `forceStop`, and is told it is already closing without.
  remove: (
    sessionId: string,
    terminalId: string,
    accepted: readonly string[] | null = null,
    forceStop = false,
  ) =>
    close(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/terminals/${encodeURIComponent(terminalId)}` +
        closeQuery(accepted, forceStop),
    ),
  createForProject: (projectId: string) =>
    request<CreatedTerminal>(
      "POST",
      `/api/v1/projects/${encodeURIComponent(projectId)}/terminals`,
    ),
  removeForProject: (
    projectId: string,
    terminalId: string,
    accepted: readonly string[] | null = null,
    forceStop = false,
  ) =>
    close(
      `/api/v1/projects/${encodeURIComponent(projectId)}/terminals/${encodeURIComponent(terminalId)}` +
        closeQuery(accepted, forceStop),
    ),
  createStandalone: () =>
    request<CreatedTerminal>("POST", "/api/v1/terminals"),
  removeStandalone: (
    terminalId: string,
    accepted: readonly string[] | null = null,
    forceStop = false,
  ) =>
    close(`/api/v1/terminals/${encodeURIComponent(terminalId)}` + closeQuery(accepted, forceStop)),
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
  removeRow: (rowId: string, accepted: readonly string[] | null = null, forceStop = false) =>
    close(`/api/v1/terminal-rows/${encodeURIComponent(rowId)}` + closeQuery(accepted, forceStop)),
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
