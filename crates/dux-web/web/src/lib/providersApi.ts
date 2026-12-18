import { SetChangedError } from "./configApi"
import { ReplyError, answerRead, refusedReplyError } from "./jsonRequest"
import type { ProseSegment } from "./prose"
import {
  type Outcome,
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
  /** True always sends scrolling to the program; false lets dux decide from what it does. */
  forward_scroll: boolean
  web_dragdrop_paste: WebDragDropPaste
  /** The CLI a wrapper runs; null lets the command's file name decide. A value the file
   * holds that dux does not know arrives as written, so it is a string, not a `KnownCli`. */
  cli: string | null
  /** Whether each tab of a known CLI keeps its own conversation. */
  track_conversations: boolean
  /** Whether dux shows the status the CLI reports for each tab. */
  track_status: boolean
  /** For a CLI that asks to approve dux's hook: whether dux passes it. */
  approval_hook: boolean
}

/** One CLI dux knows, as the server lists it. Mirrors `dux_core::viewmodel::KnownCliView`. */
export interface KnownCliEntry {
  /** The word a `cli` setting names it by. */
  name: string
  /** Its own name, for a sentence. */
  display_name: string
  /** Whether it asks once to approve dux's hook, which gives its provider the `approval_hook` setting. */
  hook_needs_approval: boolean
}

/** Whether `clis`, the CLIs dux knows, hold the one a `cli` setting names. */
export function isKnownCli(value: string, clis: readonly KnownCliEntry[]): boolean {
  return clis.some((cli) => cli.name === value)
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
  /** Every CLI dux knows, in dux's order. */
  clis: KnownCliEntry[]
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

/** What became of a provider-list save dux took: saved; still being written,
 * whose end dux's status tells; or taken with no record to follow, which
 * `said`, dux's sentence, tells the person. */
export type ProviderSaveTaken =
  | ({ kind: "saved" } & SaveProvidersResult)
  | { kind: "running" }
  | { kind: "unrecorded"; said: string }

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
  if (outcome.reason === "changed" && outcome.subject === "set" && message !== null) {
    return new SetChangedError(message)
  }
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

  save: async (request: SaveProvidersRequest): Promise<ProviderSaveTaken> => {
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
    if (!outcome.taken) throw failure(outcome)
    if (outcome.kind === "partly-done" || outcome.kind === "failed") {
      throw refusedReplyError(outcome, failure)
    }
    if (outcome.kind === "running") {
      if (outcome.withoutRecord) {
        return { kind: "unrecorded", said: statedMessage(outcome) ?? outcome.message }
      }
      return { kind: "running" }
    }
    const parsed = outcome.body
    if (typeof parsed !== "object" || parsed === null) {
      return { kind: "saved", message: statedMessage(outcome) ?? "" }
    }
    const saved = parsed as Partial<Record<keyof SaveProvidersResult, unknown>>
    return {
      kind: "saved",
      version: typeof saved.version === "string" ? saved.version : undefined,
      default_provider:
        typeof saved.default_provider === "string" ? saved.default_provider : undefined,
      message: typeof saved.message === "string" ? saved.message : "",
      segments: Array.isArray(saved.segments) ? (saved.segments as ProseSegment[]) : undefined,
    }
  },
}
