// HTTP client for Task Manager stats; polled because the event bus carries
// invalidations only. The server single-flights and caches for 1s.

import { type AnswerRead, ReplyError, answerRead, replyErrorAs } from "./jsonRequest"
import { jsonBodyOr, send } from "./reply"

export interface ProcessInfoView {
  name: string
  pid: number
  cpu_percent: number
  rss_bytes: number
  /** True for the entry that is the row's own root process. `children` includes the root so
   * the breakdown sums to the row's total; this marks the entry that restates the row. */
  is_root: boolean
}

// One sampled row. Mirrors `dux_core::viewmodel::ResourceStatsView`.
export interface ResourceStatsView {
  /** Spine id to join on (tab id for `agent`, terminal id for `terminal`);
   * `null` for `dux` and `total` rows. */
  id: string | null
  kind: "dux" | "agent" | "terminal" | "total"
  /** Human-readable description from core, for display only. */
  label: string
  pid: number | null
  /** Share of machine CPU (100 = all usable cores busy); may exceed 100
   * under fractional quotas, bursts, or sampling noise and is not clamped. */
  cpu_percent: number
  rss_bytes: number
  process_count: number
  children: ProcessInfoView[]
  /** From core (`ResourceStats::has_breakdown`): whether the breakdown adds
   * detail beyond the row itself (`children` includes the root, so a leaf has 1). */
  has_breakdown: boolean
}

export interface ResourcesResponse {
  rows: ResourceStatsView[]
}

// A failed resources fetch; carries the reader's kind, reason and sentence.
export class ResourcesFetchError extends ReplyError {
  constructor(message: string, status: number, read: AnswerRead = answerRead(null)) {
    super(message, status, read)
    this.name = "ResourcesFetchError"
  }
}

export const resourcesApi = {
  async get(signal?: AbortSignal): Promise<ResourcesResponse> {
    const outcome = await send<ResourcesResponse>("GET", "/api/v1/resources", {
      change: false,
      signal,
    })
    // An aborted poll is not a failure to surface; rethrow so the caller can ignore it.
    if (outcome.kind === "no-answer" && outcome.reason === "aborted") throw outcome.cause
    return jsonBodyOr(
      outcome,
      replyErrorAs((message, status, read) => new ResourcesFetchError(message, status, read)),
    )
  },
}
