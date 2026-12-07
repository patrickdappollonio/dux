// HTTP client for stateless directory-browse and new-agent picker reads.

import { ReplyError, answerRead } from "./jsonRequest"
import { jsonBodyOr, send } from "./reply"
import type { DirEntryView, ProjectShortcutListView } from "./types"

async function get<T>(path: string): Promise<T> {
  return jsonBodyOr(
    await send<T>("GET", path, { change: false }),
    (failed) => new ReplyError(failed.message, failed.reply.status, answerRead(failed)),
  )
}

// No X-Connection-Id header: mkdir resolves synchronously over HTTP rather than the status stream.
async function post<T>(path: string, body: unknown): Promise<T> {
  return jsonBodyOr(
    await send<T>("POST", path, { change: true, json: body }),
    (failed) => new ReplyError(failed.message, failed.reply.status, answerRead(failed)),
  )
}

export const browseApi = {
  // Null path starts at $HOME; response echoes the resolved path.
  browse: (path: string | null) =>
    get<{ path: string; entries: DirEntryView[] }>(
      path === null
        ? "/api/v1/browse"
        : `/api/v1/browse?path=${encodeURIComponent(path)}`,
    ),
  // Server validates name to a single path component; non-2xx throws a `ReplyError`.
  mkdir: (parent: string, name: string) =>
    post<{ path: string }>("/api/v1/browse/mkdir", { parent, name }),
  // Server-ordered folder shortcuts with disabled reasons and caption.
  standaloneProjectShortcuts: () =>
    get<ProjectShortcutListView>("/api/v1/standalone-agent/project-shortcuts"),
  agentName: () => get<{ name: string }>("/api/v1/agent-name"),
}
