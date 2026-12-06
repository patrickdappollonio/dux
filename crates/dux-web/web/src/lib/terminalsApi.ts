// REST client for terminal lifecycle (PTY bytes use the dedicated socket).

import { forceConnectedQuery } from "./attached"
import { createJsonRequest } from "./jsonRequest"

// `status` is the HTTP status, or 0 for a network/transport failure.
export class TerminalsApiError extends Error {
  readonly status: number

  constructor(message: string, status: number) {
    super(message)
    this.name = "TerminalsApiError"
    this.status = status
  }
}

// `row_id` is set only for project and standalone terminals.
export interface CreatedTerminal {
  terminal_id: string
  label: string
  row_id?: string
}

const request = createJsonRequest(
  (message, status) => new TerminalsApiError(message, status),
  { mapSerializationErrors: true },
)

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
    request<void>(
      "DELETE",
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/terminals/${encodeURIComponent(terminalId)}` +
        forceConnectedQuery(accepted, true),
    ),
  createForProject: (projectId: string) =>
    request<CreatedTerminal>(
      "POST",
      `/api/v1/projects/${encodeURIComponent(projectId)}/terminals`,
    ),
  removeForProject: (projectId: string, terminalId: string, accepted: readonly string[] | null = null) =>
    request<void>(
      "DELETE",
      `/api/v1/projects/${encodeURIComponent(projectId)}/terminals/${encodeURIComponent(terminalId)}` +
        forceConnectedQuery(accepted, true),
    ),
  createStandalone: () =>
    request<CreatedTerminal>("POST", "/api/v1/terminals"),
  removeStandalone: (terminalId: string, accepted: readonly string[] | null = null) =>
    request<void>(
      "DELETE",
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
    request<void>(
      "DELETE",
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
