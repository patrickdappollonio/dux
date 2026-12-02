// Scoped REST client for companion-terminal lifecycle. PTY bytes use the
// dedicated socket; these requests carry the connection id for status routing
// and surface failures as `TerminalsApiError`.

import { forceConnectedQuery } from "./attached"
import { createJsonRequest } from "./jsonRequest"

// A failed terminals REST call. `status` is the HTTP status (0 for a network/
// transport failure with no response); `message` is the parsed server detail.
export class TerminalsApiError extends Error {
  readonly status: number

  constructor(message: string, status: number) {
    super(message)
    this.name = "TerminalsApiError"
    this.status = status
  }
}

// The 201 body for a terminal create: the new terminal's id (used to open the
// nested PTY socket and focus it) plus its display label, and for a project or
// standalone terminal the row it is a tab of.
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
  // Every terminal running now, read live rather than from the workspace
  // document, which the server rebuilds a moment after a change and can
  // therefore still lack a terminal whose create has already answered.
  list: () => request<{ id: string }[]>("GET", "/api/v1/terminals"),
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
  // Project terminals (a plain shell at the project's repo root with no agent
  // attached) ride the project-nested twins of the session routes.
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
  // A standalone terminal (a plain shell in the user's home directory, owned by neither an
  // agent nor a project) rides un-nested addresses: there is no owner to nest under, and
  // nothing has to exist before it, so the create takes no id at all.
  createStandalone: () =>
    request<CreatedTerminal>("POST", "/api/v1/terminals"),
  removeStandalone: (terminalId: string, accepted: readonly string[] | null = null) =>
    request<void>(
      "DELETE",
      `/api/v1/terminals/${encodeURIComponent(terminalId)}` + forceConnectedQuery(accepted, true),
    ),
  // A terminal row's own address. `terminalIds` of a reorder must be exactly
  // the row's tabs.
  addRowTab: (rowId: string) =>
    request<CreatedTerminal>(
      "POST",
      `/api/v1/terminal-rows/${encodeURIComponent(rowId)}/terminals`,
    ),
  // Answers the lowest workspace revision certain to show the new order.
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
  // Reorder every terminal as one global list. `terminalIds` must be the complete
  // set of every current terminal id, whatever its owner, in the desired order; the server
  // validates it as a strict permutation and rejects a stale set. Terminal order is
  // runtime-only, so it resets to creation order on restart.
  reorder: (terminalIds: string[]) =>
    request<void>("POST", "/api/v1/terminals/reorder", {
      terminal_ids: terminalIds,
    }),
  // Place a project or standalone terminal's row in the agents list right after
  // `afterAgent` in the stored agent order, or first when null. The server
  // refuses an agent's own terminal, which is not a list row. Runtime-only.
  place: (terminalId: string, afterAgent: string | null) =>
    request<void>("POST", "/api/v1/terminals/place", {
      terminal_id: terminalId,
      after_agent: afterAgent,
    }),
}
