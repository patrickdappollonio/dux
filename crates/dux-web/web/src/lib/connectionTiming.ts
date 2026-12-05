// Fallback defaults mirror `dux_core::config::ServerConfig` (not enforced across languages);
// server-sent values are already normalized by `dux_core::config_effective` and used as sent.
import type { Bootstrap } from "./bootstrapApi"

// Visible seconds before showing Reconnect; 0 disables the wait.
export const DEFAULT_REPLAY_WAIT_SECONDS = 8

export const DEFAULT_RECONNECT_BACKOFF_CAP_SECONDS = 10

// 0 means unlimited reconnect attempts.
export const DEFAULT_RECONNECT_ATTEMPTS = 8

export const DEFAULT_RECONNECT_ATTEMPT_TIMEOUT_SECONDS = 10

export const DEFAULT_CHANGES_REQUEST_TIMEOUT_SECONDS = 30

// Bounds the server's initial response, not the full agent creation.
export const DEFAULT_NEW_AGENT_REQUEST_TIMEOUT_SECONDS = 30

/// How often a visible page sends its one periodic frame while it is NOT the
/// owner-and-visible pair that owes the engine a faster viewed ping.
export const DEFAULT_HEARTBEAT_SECONDS = 15

/// Seconds of VISIBLE time to wait for the server's answer to a beat before
/// treating the socket as half-open and forcing a plain reconnect.
export const DEFAULT_HEARTBEAT_DEADLINE_SECONDS = 30

// Partial so tests can publish individual fields without a full Bootstrap.
export type ConnectionTimingDoc = Partial<
  Pick<
    Bootstrap,
    | "replay_wait_seconds"
    | "reconnect_backoff_cap_seconds"
    | "heartbeat_seconds"
    | "heartbeat_deadline_seconds"
    | "reconnect_attempts"
    | "reconnect_attempt_timeout_seconds"
    | "changes_request_timeout_seconds"
    | "new_agent_request_timeout_seconds"
  >
>

let published: ConnectionTimingDoc | undefined = undefined

// Module-scoped so long-lived sockets and timers read live updates instead of stale closures.
export function publishConnectionTiming(doc: ConnectionTimingDoc | undefined): void {
  published = doc
}

// Requires a non-negative integer; 0 is preserved as "unlimited".
function count(value: number | undefined, fallback: number): number {
  if (typeof value !== "number" || !Number.isInteger(value)) return fallback
  if (value < 0) return fallback
  return value
}

// Passes 0 through because the server only sends 0 when it means "disabled".
function seconds(value: number | undefined, fallback: number): number {
  if (typeof value !== "number" || !Number.isFinite(value)) return fallback * 1000
  if (value < 0) return fallback * 1000
  return value * 1000
}

export function replayWaitMs(): number {
  return seconds(published?.replay_wait_seconds, DEFAULT_REPLAY_WAIT_SECONDS)
}

export function reconnectBackoffCapMs(): number {
  return seconds(published?.reconnect_backoff_cap_seconds, DEFAULT_RECONNECT_BACKOFF_CAP_SECONDS)
}

export function reconnectAttemptBudget(): number {
  return count(published?.reconnect_attempts, DEFAULT_RECONNECT_ATTEMPTS)
}

export function reconnectAttemptTimeoutMs(): number {
  return seconds(
    published?.reconnect_attempt_timeout_seconds,
    DEFAULT_RECONNECT_ATTEMPT_TIMEOUT_SECONDS,
  )
}

export function changesRequestTimeoutMs(): number {
  return seconds(
    published?.changes_request_timeout_seconds,
    DEFAULT_CHANGES_REQUEST_TIMEOUT_SECONDS,
  )
}

export function newAgentRequestTimeoutMs(): number {
  return seconds(
    published?.new_agent_request_timeout_seconds,
    DEFAULT_NEW_AGENT_REQUEST_TIMEOUT_SECONDS,
  )
}

export function heartbeatPeriodMs(): number {
  return seconds(published?.heartbeat_seconds, DEFAULT_HEARTBEAT_SECONDS)
}

export function heartbeatDeadlineMs(): number {
  return seconds(published?.heartbeat_deadline_seconds, DEFAULT_HEARTBEAT_DEADLINE_SECONDS)
}
