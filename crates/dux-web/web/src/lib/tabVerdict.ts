import type { ReactNode } from "react"

import { chip, prose, renderProse, type Prose } from "@/lib/prose"
import { runClockAgeSeconds } from "@/lib/serverClock"
import type { TabRunVerdict } from "@/lib/types"

// Mirrors `dux_core::tab_verdict` word-for-word (using typographic apostrophes)
// so dormant cards match across TUI and web; uses prose ages, not `relativeTime`.

const MINUTE = 60
const HOUR = 60 * MINUTE
const DAY = 24 * HOUR

/** Formats an age as coarse prose ("moments ago", "about 2 minutes ago");
 * boundaries sit at rounding midpoints to avoid outputs like "about 60 minutes ago". */
export function humanizeAgeAgo(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds))
  if (s < 45) return "moments ago"
  if (s < 90) return "about a minute ago"
  if (s < HOUR - MINUTE / 2) {
    return `about ${Math.floor((s + MINUTE / 2) / MINUTE)} minutes ago`
  }
  if (s < 90 * MINUTE) return "about an hour ago"
  if (s < DAY - HOUR / 2) {
    return `about ${Math.floor((s + HOUR / 2) / HOUR)} hours ago`
  }
  if (s < 36 * HOUR) return "about a day ago"
  return `about ${Math.floor((s + DAY / 2) / DAY)} days ago`
}

/** Formats `verdict` aged against the server's run clock, falling back to the
 * generic sentence before the clock has synced. */
export function verdictSentenceNow(verdict: TabRunVerdict): string {
  const ageSeconds = runClockAgeSeconds(verdict.ended_at)
  return ageSeconds === null
    ? genericEndingSentence()
    : endingSentence(verdict, ageSeconds)
}

/** The sentence on how `verdict`'s run ended, aged now, with any agent it
 * names as a chip: a blocked start's sentence names the agent in the way. */
export function renderVerdictNow(verdict: TabRunVerdict): ReactNode {
  return verdict.ending === "conversation_blocked" && verdict.blocked
    ? renderProse(blockedProse(verdict.blocked))
    : verdictSentenceNow(verdict)
}

/** Formats the dormant-card sentence for `verdict` at `ageSeconds` elapsed;
 * unknown wire endings fall back to the generic sentence. */
export function endingSentence(verdict: TabRunVerdict, ageSeconds: number): string {
  const age = humanizeAgeAgo(ageSeconds)
  switch (verdict.ending) {
    case "launch_failed":
      return `Its last run could not be launched ${age}: ${verdict.error ?? "no reason given"}`
    case "exited":
      // Missing status falls back instead of defaulting to 0 (a clean exit).
      return verdict.status == null
        ? genericEndingSentence()
        : `Its last run exited with status ${verdict.status} ${age}, so dux didn\u2019t start it again on its own.`
    case "exited_unknown":
      return `Its last run exited with an unknown status ${age}, so dux didn\u2019t start it again on its own.`
    case "conversation_missing":
      return verdict.wording === "gone" || verdict.wording === "open_elsewhere"
        ? `This tab\u2019s conversation could not be reopened ${age}: ${missingWhy(verdict.wording)}. dux kept it and started nothing; try again, or start a new conversation.`
        : `Its last run ended ${age} before this tab\u2019s conversation opened, so dux kept the conversation and started nothing. Its last output says what happened; try again, or start a new conversation.`
    case "conversation_blocked":
      // Worded with the agent's name as a chip by `blockedProse`.
      return genericEndingSentence()
    case "rapid_clean_exit":
      // Matches RAPID_EXIT_WINDOW in crates/dux-core/src/engine/lifecycle.rs (not sent on wire).
      return `Its last run ended ${age} in under five seconds with status 0, which dux treats as a run that never came up.`
    default:
      return genericEndingSentence()
  }
}

/** Why a reopen failed, as `dux_core::tab_verdict::ending_sentence` words it. */
function missingWhy(wording: "gone" | "open_elsewhere"): string {
  return wording === "gone"
    ? "the CLI says it does not exist"
    : "the CLI says it is open somewhere else"
}

/** Why nothing started, as `dux_core::conversation::Blocked::sentence` words it. */
export function blockedProse(blocked: NonNullable<TabRunVerdict["blocked"]>): Prose {
  return blocked.reason === "folder_has_another"
    ? prose`Continuing here would pick the conversation a tab of ${chip(blocked.agent_label)} has in this folder. Start a new conversation here instead.`
    : prose`This conversation is open in a tab of ${chip(blocked.agent_label)}. Close it there first, or start a new conversation here.`
}

/** Whether the card offers to start a new conversation: the tab's own one did
 * not open, or another tab has it. */
export function offersNewConversation(verdict: TabRunVerdict | null | undefined): boolean {
  return verdict?.ending === "conversation_missing" || verdict?.ending === "conversation_blocked"
}

/** Fallback wording when a verdict is missing, unknown, or lacks an exit status. */
export function genericEndingSentence(): string {
  return "Its last run ended with an error or a non-zero exit, so dux didn\u2019t start it again on its own."
}
