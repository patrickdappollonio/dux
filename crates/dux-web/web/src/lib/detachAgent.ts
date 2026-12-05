import {
  DEFAULT_SHUTDOWN_TIMEOUT_SECONDS,
  type Bootstrap,
} from "./bootstrapApi"
import { type Prose, quotedChip } from "./prose"

export function shutdownGraceSeconds(
  bootstrap: Pick<Bootstrap, "shutdown_timeout_seconds"> | null | undefined,
): number {
  const value = bootstrap?.shutdown_timeout_seconds
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? value
    : DEFAULT_SHUTDOWN_TIMEOUT_SECONDS
}

/** Mirrors dux-core's `detach_confirm_prose`, pinned by
 * `crates/dux-core/tests/fixtures/prose_cross_language.json`. */
export function detachConfirmProse(
  label: string,
  graceSeconds: number,
  liveTabs: number,
): Prose {
  const body: Prose = [
    "dux will ask ",
    quotedChip(label),
    ` to shut down and wait up to ${graceSeconds} seconds ` +
      `for it to exit before forcing it. The agent stays in the list as Detached, ` +
      `and you can resume it later. Anything the agent is doing right now is ` +
      `interrupted.`,
  ]
  return liveTabs > 1
    ? [...body, ` All ${liveTabs} running tabs stop together.`]
    : body
}

export function forceStopConfirmProse(label: string): Prose {
  return [
    "dux will stop ",
    quotedChip(label),
    ` immediately, with no shutdown wait. Anything it ` +
      `is doing right now is lost. The agent stays in the list as Detached, and ` +
      `you can resume it later.`,
  ]
}

/** Prefers the server's `SessionView::detachable` oracle so web and TUI agree;
 * falls back to scanning `tabs` for older servers that omit it. */
export function agentIsDetachable(session: {
  detachable?: boolean
  tabs: { has_live_process: boolean }[]
}): boolean {
  return session.detachable ?? session.tabs.some((tab) => tab.has_live_process)
}
