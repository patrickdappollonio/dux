// REST client for provider-tab lifecycle (PTY bytes use the dedicated socket).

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

export class TabsApiError extends ReplyError {
  constructor(message: string, status: number, read: AnswerRead) {
    super(message, status, read)
    this.name = "TabsApiError"
  }
}

export interface CreatedTab {
  tab_id: string
  provider: string
}

/** What a tab close dux took came to. `promoted` names the tab that took the
 * slot when the close ended at once and the closed tab held it, before the
 * workspace spine shows it. */
export interface ClosedTab {
  accepted: Accepted
  promoted: string | null
}

/** The error a tab action's reply is read as when dux did not take it, or
 * took it under a record that has already failed. */
function actionError(outcome: Outcome<unknown>): Error {
  if (outcome.kind === "failed" && outcome.record !== null) {
    return new RecordFailedError(outcome, outcome.record.id)
  }
  const read = answerRead(outcome)
  if (outcome.reason === "attached") {
    const blockers = attachedBlockers(outcome.reply.status, outcome.body)
    if (blockers !== null) return new AttachedReplyError(blockers, read.said)
  }
  return new TabsApiError(outcome.message, unansweredOutcome(outcome) ? 0 : outcome.reply.status, read)
}

/** Sends a tab action dux answers with what it did or the record that
 * follows it, whose end dux's status tells. */
function sendAction(method: string, path: string): Promise<Outcome<unknown>> {
  return send(method, path, { change: true, connection: true })
}

async function takenAction(path: string): Promise<Accepted> {
  return acceptedOr(await sendAction("POST", path), actionError)
}

async function closeTab(path: string): Promise<ClosedTab> {
  const outcome = await sendAction("DELETE", path)
  const accepted = acceptedOr(outcome, actionError)
  const { body } = outcome
  const promoted =
    accepted.kind === "made" && typeof body === "object" && body !== null && "promoted" in body
      ? body.promoted
      : null
  return { accepted, promoted: typeof promoted === "string" ? promoted : null }
}

// The 200 body for a tab reorder: the lowest workspace revision certain to show it.
export interface ReorderedTabs {
  min_workspace_rev?: number
}

const request = createJsonRequest(
  (message, status, _responseText, read) => new TabsApiError(message, status, read),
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
    closeTab(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/tabs/${encodeURIComponent(tabId)}` +
        forceConnectedQuery(accepted, true),
    ),
  // Clears any recorded launch-failure verdict (which opening the PTY socket
  // alone refuses) and starts the dormant tab.
  start: (sessionId: string, tabId: string) =>
    takenAction(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/tabs/${encodeURIComponent(tabId)}/start`,
    ),
  // Stop a tab: its process ends and the tab stays, dormant. The agent detaches
  // when it was the last running tab.
  stop: (sessionId: string, tabId: string, accepted: readonly string[] | null = null) =>
    takenAction(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/tabs/${encodeURIComponent(tabId)}/stop` +
        forceConnectedQuery(accepted, true),
    ),
  // Moves the first-tab pin without restarting; confirmation arrives via status.
  makeFirst: (sessionId: string, tabId: string) =>
    takenAction(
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
