// REST client for provider-tab lifecycle (PTY bytes use the dedicated socket).

import { forceConnectedQuery } from "./attached"
import { createJsonRequest } from "./jsonRequest"

// `status` is the HTTP status, or 0 for a network/transport failure.
export class TabsApiError extends Error {
  readonly status: number

  constructor(message: string, status: number) {
    super(message)
    this.name = "TabsApiError"
    this.status = status
  }
}

export interface CreatedTab {
  tab_id: string
  provider: string
}

// `promoted` is set only when closing the slot tab promoted another tab,
// arriving before the workspace spine updates.
export interface ClosedTab {
  detached: boolean
  promoted?: string
}

// The 200 body for a tab reorder: the lowest workspace revision certain to show it.
export interface ReorderedTabs {
  min_workspace_rev?: number
}

const request = createJsonRequest(
  (message, status) => new TabsApiError(message, status),
  { mapSerializationErrors: true },
)

export const tabsApi = {
  // Omitting `provider` uses the project default.
  create: (sessionId: string, provider?: string) =>
    request<CreatedTab>(
      "POST",
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/tabs`,
      provider === undefined ? {} : { provider },
    ),
  // Closing the last live tab detaches the agent; closing the slot tab promotes
  // the leftmost sibling. Refused with 400 when it is the agent's only tab.
  remove: (sessionId: string, tabId: string, accepted: readonly string[] | null = null) =>
    request<ClosedTab | undefined>(
      "DELETE",
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/tabs/${encodeURIComponent(tabId)}` +
        forceConnectedQuery(accepted, true),
    ),
  // Clears any recorded launch-failure verdict (which opening the PTY socket
  // alone refuses) and starts the dormant tab.
  start: (sessionId: string, tabId: string) =>
    request<void>(
      "POST",
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/tabs/${encodeURIComponent(tabId)}/start`,
    ),
  // Stop a tab: its process ends and the tab stays, dormant. The agent detaches
  // when it was the last running tab.
  stop: (sessionId: string, tabId: string, accepted: readonly string[] | null = null) =>
    request<void>(
      "POST",
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/tabs/${encodeURIComponent(tabId)}/stop` +
        forceConnectedQuery(accepted, true),
    ),
  // Moves the first-tab pin without restarting; confirmation arrives via status.
  makeFirst: (sessionId: string, tabId: string) =>
    request<void>(
      "POST",
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/tabs/${encodeURIComponent(tabId)}/make-first`,
    ),
  // Persist a new left-to-right order for the agent's tabs, the slot tab included. `tabIds`
  // must be the complete set. Which tab holds the slot does not change.
  reorder: (sessionId: string, tabIds: string[]) =>
    request<ReorderedTabs | undefined>(
      "POST",
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/tabs/reorder`,
      { tab_ids: tabIds },
    ),
  // Retarget a tab's provider (effective on its next launch).
  patch: (sessionId: string, tabId: string, provider: string) =>
    request<void>(
      "PATCH",
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/tabs/${encodeURIComponent(tabId)}`,
      { provider },
    ),
  // Persists the focused tab (`null` clears); fire-and-forget so selection does not block.
  setFocusedTab: (sessionId: string, tabId: string | null) =>
    request<void>(
      "PUT",
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/focused-tab`,
      { tab_id: tabId },
    ).catch((err: unknown) => {
      console.error("Failed to persist the focused tab.", err)
    }),
}
