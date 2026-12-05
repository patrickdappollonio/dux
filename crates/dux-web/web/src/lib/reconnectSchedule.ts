// Pure reconnect backoff and attempt-budget arithmetic used by `ReconnectingSocket`.

/// The first gap, and the one every reset returns to. Half a second is short
/// enough that a server bouncing in place is back before the user notices.
export const RECONNECT_MIN_MS = 500

/// Decision after a failure: `attempt` is the next attempt number to schedule,
/// and `attempts` on `give_up` is the total made.
export type ReconnectStep =
  | { kind: "retry"; attempt: number; delayMs: number }
  | { kind: "give_up"; attempts: number }

export type ReconnectPlanInput = {
  /// Consecutive failed attempts including this one (abandoned opens included).
  failures: number
  /// `[server] reconnect_backoff_cap_seconds` in milliseconds.
  capMs: number
  /// `[server] reconnect_attempts`, where `0` means never give up.
  budget: number
}

/// Backoff gap after `failures` failures, doubling from the floor up to `capMs`.
/// Floored at `RECONNECT_MIN_MS` so a tiny cap cannot create a hot retry loop.
export function retryDelayMs(failures: number, capMs: number): number {
  const doubled = RECONNECT_MIN_MS * 2 ** Math.max(0, failures - 1)
  return Math.max(RECONNECT_MIN_MS, Math.min(doubled, capMs))
}

/// Whether `failures` exhausts `budget`; a budget of `0` never gives up.
export function budgetSpent(failures: number, budget: number): boolean {
  if (budget <= 0) return false
  return failures >= budget
}

export function planNextAttempt(input: ReconnectPlanInput): ReconnectStep {
  if (budgetSpent(input.failures, input.budget)) {
    return { kind: "give_up", attempts: input.failures }
  }
  return {
    kind: "retry",
    attempt: input.failures + 1,
    delayMs: retryDelayMs(input.failures, input.capMs),
  }
}
