// Report branch deletion from the server outcome, not the requested checkbox:
// git may refuse to delete a branch still checked out elsewhere.

import type { FinalTone } from "@/lib/notify"
import { chip, type Prose, prose, quotedChip, wireProse } from "@/lib/prose"
import { singleQuoted } from "@/lib/shellQuote"
import type { DeleteLeftoverFolderReply } from "@/lib/types"

/** Server branch-deletion outcome (mirrors `project_reads.rs` `BranchOutcomeReply`);
 * `null`/absent means no branch deletion was attempted. */
export interface WorktreeBranchOutcome {
  name: string
  outcome: "deleted" | "already_gone" | "refused" | (string & {})
  reason?: string | null
}

export interface DeleteWorktreeReply {
  branch?: WorktreeBranchOutcome | null
}

export interface WorktreeDeleteReport {
  tone: FinalTone
  /** Every name (the path, the branch, the command to run) is a chip. */
  message: Prose
  /** Sticky only on refused branch deletion, where recovery happens outside dux. */
  sticky: boolean
}

/** Toast payload for a successful worktree removal. */
export function worktreeDeleteReport(
  worktreePath: string,
  reply: DeleteWorktreeReply | null | undefined,
): WorktreeDeleteReport {
  const branch = reply?.branch ?? null
  if (branch === null) {
    return {
      tone: "success",
      message: prose`Removed the worktree at ${chip(worktreePath)}. Its branch is still there.`,
      sticky: false,
    }
  }
  if (branch.outcome === "deleted") {
    return {
      tone: "success",
      message: prose`Removed the worktree at ${chip(worktreePath)} and deleted its branch ${quotedChip(branch.name)}.`,
      sticky: false,
    }
  }
  if (branch.outcome === "already_gone") {
    return {
      tone: "success",
      message: prose`Removed the worktree at ${chip(worktreePath)}. Its branch ${quotedChip(branch.name)} was already gone.`,
      sticky: false,
    }
  }
  // Refused or unrecognized server outcome: keep warning sticky rather than claiming deletion.
  const reason = cleanReason(branch.reason)
  return {
    tone: "warning",
    message: prose`Removed the worktree at ${chip(worktreePath)}, but git refused to delete its branch ${quotedChip(branch.name)}: ${reason} Delete it yourself with ${chip(`git branch -D ${singleQuoted(branch.name)}`)}, or leave it and give the next agent a different name.`,
    sticky: true,
  }
}

/** Non-sticky toast for a left-over folder delete, using `dux-core`'s message
 * verbatim and `reply.warning` (not `reply.removed`) for the tone. */
export function leftoverDeleteReport(
  reply: DeleteLeftoverFolderReply,
): { tone: FinalTone; message: string | Prose } {
  return {
    tone: reply.warning ? "warning" : "success",
    message: wireProse(reply.message, reply.segments),
  }
}

// Mirrors `dux_core::git` error-line tidying: drops prefix and ensures terminal punctuation.
function cleanReason(reason: string | null | undefined): string {
  const trimmed = (reason ?? "").trim()
  const stripped = trimmed.startsWith("error: ")
    ? trimmed.slice("error: ".length)
    : trimmed.startsWith("fatal: ")
      ? trimmed.slice("fatal: ".length)
      : trimmed
  if (stripped === "") return "git gave no reason."
  return /[.!?]$/.test(stripped) ? stripped : `${stripped}.`
}
