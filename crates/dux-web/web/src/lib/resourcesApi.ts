// HTTP client for Task Manager stats; polled because the event bus carries
// invalidations only. The server single-flights and caches for 1s.

import { apiFetch, rethrowAuthInterruption } from "./apiFetch"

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

// A failed resources fetch. `status` is the HTTP status, 0 for a transport failure with no
// response, so a caller can tell an engine restart (503) from a network blip.
export class ResourcesFetchError extends Error {
  readonly status: number

  constructor(message: string, status: number) {
    super(message)
    this.name = "ResourcesFetchError"
    this.status = status
  }
}

export const resourcesApi = {
  async get(signal?: AbortSignal): Promise<ResourcesResponse> {
    let resp: Response
    try {
      resp = await apiFetch("/api/v1/resources", {
        credentials: "same-origin",
        signal,
      })
    } catch (e) {
      rethrowAuthInterruption(e)
      // An aborted poll is not a failure to surface; rethrow so the caller can ignore it.
      if (e instanceof DOMException && e.name === "AbortError") throw e
      throw new ResourcesFetchError("Could not reach the server.", 0)
    }
    if (!resp.ok) {
      const detail = (await resp.text().catch(() => "")).trim()
      throw new ResourcesFetchError(
        detail || `request failed (${resp.status})`,
        resp.status,
      )
    }
    return (await resp.json()) as ResourcesResponse
  },
}
