// HTTP client for stateless directory-browse and new-agent picker reads.

import { apiFetch, rethrowAuthInterruption } from "./apiFetch"
import type { DirEntryView, ProjectShortcutListView } from "./types"

async function get<T>(path: string): Promise<T> {
  let resp: Response
  try {
    resp = await apiFetch(path, { credentials: "same-origin" })
  } catch (e) {
    rethrowAuthInterruption(e)
    throw new Error("Could not reach the server.", { cause: e })
  }
  if (!resp.ok) {
    const detail = (await resp.text().catch(() => "")).trim()
    throw new Error(detail || `request failed (${resp.status})`)
  }
  return (await resp.json()) as T
}

// No X-Connection-Id header: mkdir resolves synchronously over HTTP rather than the status stream.
async function post<T>(path: string, body: unknown): Promise<T> {
  let resp: Response
  try {
    resp = await apiFetch(path, {
      method: "POST",
      credentials: "same-origin",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    })
  } catch (e) {
    rethrowAuthInterruption(e)
    throw new Error("Could not reach the server.", { cause: e })
  }
  if (!resp.ok) {
    const detail = (await resp.text().catch(() => "")).trim()
    throw new Error(detail || `request failed (${resp.status})`)
  }
  return (await resp.json()) as T
}

export const browseApi = {
  // Null path starts at $HOME; response echoes the resolved path.
  browse: (path: string | null) =>
    get<{ path: string; entries: DirEntryView[] }>(
      path === null
        ? "/api/v1/browse"
        : `/api/v1/browse?path=${encodeURIComponent(path)}`,
    ),
  // Server validates name to a single path component; non-2xx throws server text.
  mkdir: (parent: string, name: string) =>
    post<{ path: string }>("/api/v1/browse/mkdir", { parent, name }),
  // Server-ordered folder shortcuts with disabled reasons and caption.
  standaloneProjectShortcuts: () =>
    get<ProjectShortcutListView>("/api/v1/standalone-agent/project-shortcuts"),
  agentName: () => get<{ name: string }>("/api/v1/agent-name"),
}
