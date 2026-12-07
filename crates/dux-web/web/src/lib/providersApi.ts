import { SetChangedError } from "./configApi"
import { ReplyError, answerRead } from "./jsonRequest"
import type { ProseSegment } from "./prose"
import {
  type Outcome,
  bodyOr,
  jsonBodyOr,
  plainError,
  send,
  statedMessage,
  unansweredOutcome,
} from "./reply"

export { SetChangedError }

export type WebDragDropPaste = "bare" | "single_quoted" | "double_quoted" | "backslash_escaped"

export interface ProviderSettings {
  command: string
  args: string[]
  resume_args: string[]
  resume_wait_timeout_ms: number
  install_hint: string | null
  forward_scroll: boolean | null
  web_dragdrop_paste: WebDragDropPaste
}

export interface ProviderProjectUse {
  id: string
  name: string
}

export interface ProviderAgentUse {
  id: string
  name: string
  running: boolean
}

export interface ProviderTabUse {
  id: string
  session_id: string
  agent_name: string
  running: boolean
}

export interface ProviderUsage {
  is_default: boolean
  projects: ProviderProjectUse[]
  agents: ProviderAgentUse[]
  tabs: ProviderTabUse[]
}

export interface ProviderEntry {
  name: string
  built_in: boolean
  settings: ProviderSettings
  shipped: ProviderSettings | null
  usage: ProviderUsage
}

export interface ProvidersSnapshot {
  default_provider: string
  version: string
  providers: ProviderEntry[]
}

export interface SaveProviderEntry {
  name: string
  renamed_from?: string | null
  /** Added in this save: it never continues a saved provider of the same name. */
  is_new?: boolean
  settings: ProviderSettings
}

export interface SaveProvidersRequest {
  providers: SaveProviderEntry[]
  default_provider?: string
  version?: string
  forceConnected?: boolean
}

export interface SaveProvidersResult {
  version?: string
  default_provider?: string
  message: string
  segments?: ProseSegment[]
}

/** A provider-list save dux refused or could not finish, read by its reason
 * and carrying the record a half-saved save names. */
export class ProvidersApiError extends ReplyError {
  constructor(message: string, status: number, read: ReturnType<typeof answerRead>) {
    super(message, status, read)
    this.name = "ProvidersApiError"
  }
}

function failure(outcome: Outcome<unknown>): Error {
  if (unansweredOutcome(outcome)) return plainError(outcome)
  const message = statedMessage(outcome)
  if (outcome.reason === "changed" && message !== null) return new SetChangedError(message)
  return new ProvidersApiError(outcome.message, outcome.reply.status, answerRead(outcome))
}

const DEADLINE_MS = 15_000

export const providersApi = {
  read: async (): Promise<ProvidersSnapshot> =>
    jsonBodyOr(
      await send<ProvidersSnapshot>("GET", "/api/v1/providers", {
        change: false,
        timeoutMs: DEADLINE_MS,
      }),
      failure,
    ),

  save: async (request: SaveProvidersRequest): Promise<SaveProvidersResult> => {
    const { forceConnected, ...body } = request
    const path = forceConnected
      ? "/api/v1/providers?force_connected=true"
      : "/api/v1/providers"
    const outcome = await send("PUT", path, {
      change: true,
      json: body,
      connection: true,
      timeoutMs: DEADLINE_MS,
    })
    const parsed = bodyOr(outcome, failure)
    if (typeof parsed !== "object" || parsed === null) {
      return { message: "Saved provider settings." }
    }
    const saved = parsed as Partial<Record<keyof SaveProvidersResult, unknown>>
    return {
      version: typeof saved.version === "string" ? saved.version : undefined,
      default_provider:
        typeof saved.default_provider === "string" ? saved.default_provider : undefined,
      message: typeof saved.message === "string" ? saved.message : "Saved provider settings.",
      segments: Array.isArray(saved.segments) ? (saved.segments as ProseSegment[]) : undefined,
    }
  },
}
