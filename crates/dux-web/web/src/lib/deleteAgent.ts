// Delete-agent dialog prose mirroring dux-core's `delete_agent_prose`, pinned
// by `crates/dux-core/tests/fixtures/prose_cross_language.json`.

import { assertNever } from "./assertNever"
import { chip, endProse, joinProse, type Prose } from "./prose"
import type { FolderFilesReply } from "./sessionsApi"

/** Mirrors dux-core's `unpushed_count_failure_prose`. */
export function unpushedCountFailureProse(
  branches: string[],
  reason: string,
): Prose {
  return [
    "dux could not count the unpushed commits on ",
    ...branches.flatMap((branch, index): Prose =>
      index === 0 ? [chip(branch)] : [" and ", chip(branch)],
    ),
    ` (${reason}); `,
    branches.length > 1
      ? "check them before deleting them."
      : "check it before deleting it.",
  ]
}

/** Who made a branch the delete dialog offers, as the server judged it. */
export type BranchOrigin =
  | "dux"
  | "attached"
  | "adopted"
  | "not_dux"
  | "after"
  | "before"
  | "unknown"

// `[a]`, `[a] and [b]`, `[a], [b] and [c]` with `joiner` before the last.
function nameList(names: readonly string[], joiner: string): Prose {
  return names.flatMap((name, index): Prose => {
    if (index === 0) return [chip(name)]
    return [index + 1 === names.length ? joiner : ", ", chip(name)]
  })
}

// Sentences joined by one space, with adjacent words merged the way
// `dux_core::prose` merges them.
function sentences(parts: readonly Prose[]): Prose {
  return joinProse(
    parts.filter((part) => part.length > 0),
    " ",
  )
}

export function currentBranchLabelProse(branch: string): Prose {
  return ["Also delete the branch ", chip(branch)]
}

export function otherBranchesLabelProse(branches: readonly string[]): Prose {
  return joinProse(
    [
      [
        branches.length === 1
          ? "Also delete the other branch this agent was on: "
          : "Also delete the other branches this agent was on: ",
      ],
      nameList(branches, " and "),
    ],
    "",
  )
}

/** Mirrors dux-core's `branch_loss_prose`; returns `null` when no commits would be lost. */
export function branchLossProse(
  branches: readonly string[],
  lost: { count: number; has_remote_refs: boolean } | { failed: string },
): Prose | null {
  if ("failed" in lost) return unpushedCountFailureProse([...branches], lost.failed)
  if (lost.count === 0) return null
  const [nowhere, tail] = lost.has_remote_refs
    ? ["on no remote and no branch that stays", ""]
    : ["on no branch that stays", ", and this repository has no remote"]
  const said =
    lost.count === 1
      ? ` loses 1 commit that is ${nowhere}${tail}.`
      : ` loses ${lost.count} commits that are ${nowhere}${tail}.`
  return ["Deleting ", ...nameList(branches, " and "), said]
}

/** Returns `null` when dux created the branch; unrecognized origins fall back to `unknown`. */
export function currentBranchWarningProse(origin: BranchOrigin): Prose | null {
  let reason: string | null
  switch (origin) {
    case "dux":
      return null
    case "after":
      reason = null
      break
    case "attached":
    case "before":
      reason = "This branch existed before the agent."
      break
    case "adopted":
      reason = "This branch came with the worktree this agent adopted."
      break
    case "not_dux":
      reason = "This branch is not one dux created."
      break
    default:
      reason =
        "dux cannot tell when this branch was made, so it may not be this agent's."
  }
  return reason === null ? null : [reason]
}

export function otherBranchesWarningProse(
  others: readonly { name: string; origin: BranchOrigin }[],
  ticked: boolean,
): Prose {
  const known = new Set<string>([
    "dux",
    "attached",
    "adopted",
    "not_dux",
    "after",
    "before",
    "unknown",
  ])
  const named = (pick: (origin: BranchOrigin) => boolean): string[] =>
    others
      .filter((other) =>
        pick(known.has(other.origin) ? other.origin : "unknown"),
      )
      .map((other) => other.name)
  const parts: Prose[] = []
  const before = named((o) => o === "attached" || o === "before")
  if (before.length > 0)
    parts.push([...nameList(before, " and "), " existed before the agent."])
  const adopted = named((o) => o === "adopted")
  if (adopted.length > 0)
    parts.push([
      ...nameList(adopted, " and "),
      " came with the worktree this agent adopted.",
    ])
  const notDux = named((o) => o === "not_dux")
  if (notDux.length > 0)
    parts.push([
      ...nameList(notDux, " and "),
      notDux.length === 1
        ? " is not one dux created."
        : " are not ones dux created.",
    ])
  const after = named((o) => o === "after")
  if (after.length > 0)
    parts.push([
      "dux did not make ",
      ...nameList(after, " or "),
      after.length === 1
        ? ". It appeared after this agent started, so the agent, or something else working in the repository, may have made it."
        : ". They appeared after this agent started, so the agent, or something else working in the repository, may have made them.",
    ])
  const unknown = named((o) => o === "unknown")
  if (unknown.length > 0)
    parts.push([
      "dux cannot tell when ",
      ...nameList(unknown, " and "),
      unknown.length === 1 ? " was made." : " were made.",
    ])
  const many = others.length > 1
  if (!ticked)
    parts.push([
      many
        ? "Unticked, they stay as ordinary branches."
        : "Unticked, it stays as an ordinary branch.",
    ])
  return sentences(parts)
}

export function branchesCheckingProse(): Prose {
  return ["Looking for unpushed work on the branches…"]
}

export type UnpushedAnswer =
  | { count: number; has_remote_refs: boolean }
  | { failed: string }

/** Mirrors dux-core's `branches_checked_prose`; returns `{ ok: null }` when no
 * branch box is offered, or `{ failed }` if any offered count failed. */
export function branchesCheckedProse(
  current: string | null,
  currentLost: UnpushedAnswer,
  others: readonly string[],
  othersLost: UnpushedAnswer,
  bothLost: UnpushedAnswer,
):
  | { ok: { prose: Prose; losesCommits: boolean } | null }
  | { failed: Prose } {
  const offered = [...(current === null ? [] : [current]), ...others]
  if (offered.length === 0) return { ok: null }
  const [currentFailed, othersFailed] = boxCountFailures(
    current === null ? null : currentLost,
    others.length > 0 ? othersLost : null,
    bothLost,
  )
  const reason = currentFailed ?? othersFailed
  if (reason !== null)
    return {
      failed: unpushedCountFailureProse(
        [
          ...(current !== null && currentFailed !== null ? [current] : []),
          ...(othersFailed !== null ? others : []),
        ],
        reason,
      ),
    }
  const lost =
    current !== null ? (others.length > 0 ? bothLost : currentLost) : othersLost
  if ("failed" in lost)
    return { failed: unpushedCountFailureProse(offered, lost.failed) }
  const noRemote = !lost.has_remote_refs
  if (lost.count === 0) {
    const where: Prose =
      offered.length <= 2
        ? nameList(offered, noRemote ? " and " : " or ")
        : [
            noRemote
              ? `the ${offered.length} branches`
              : `any of the ${offered.length} branches`,
          ]
    return {
      ok: {
        prose: noRemote
          ? [
              "Everything on ",
              ...where,
              " is also on another branch, and this repository has no remote.",
            ]
          : ["No unpushed work on ", ...where, "."],
        losesCommits: false,
      },
    }
  }
  const holds = (answer: UnpushedAnswer) => !("failed" in answer) && answer.count > 0
  const named = [
    ...(current !== null && holds(currentLost) ? [current] : []),
    ...(holds(othersLost) ? others : []),
  ]
  const holding = named.length > 0 ? named : offered
  const one = lost.count === 1
  const where: Prose =
    holding.length > 2 ? [`${holding.length} branches`] : nameList(holding, " and ")
  const tail = noRemote
    ? one
      ? " is on no other branch, and this repository has no remote."
      : " are on no other branch, and this repository has no remote."
    : one
      ? " isn't pushed anywhere."
      : " aren't pushed anywhere."
  return {
    ok: {
      prose: joinProse(
        [[one ? "1 commit on " : `${lost.count} commits on `], where, [tail]],
        "",
      ),
      losesCommits: true,
    },
  }
}

/** Mirrors dux-core's `box_count_failures`; returns `[currentError, othersError]`
 * where a non-null reason disables that checkbox so its branches are kept. */
export function boxCountFailures(
  currentLost: UnpushedAnswer | null,
  othersLost: UnpushedAnswer | null,
  bothLost: UnpushedAnswer,
): [string | null, string | null] {
  const failed = (answer: UnpushedAnswer) =>
    "failed" in answer ? answer.failed : null
  const both =
    currentLost !== null && othersLost !== null ? failed(bothLost) : null
  return [
    currentLost === null ? null : (failed(currentLost) ?? both),
    othersLost === null ? null : (failed(othersLost) ?? both),
  ]
}

/** A short app-supplied phrase (parenthetical) or dux's own sentence(s) from an answer. */
export type CheckFailureReason = string | { answer: Prose }

export function branchesCheckFailedProse(reason: CheckFailureReason): Prose {
  if (typeof reason === "string") {
    return [`dux could not check the branches (${reason}), so they will be kept.`]
  }
  return joinProse(
    [["dux could not check the branches, so they will be kept."], endProse(reason.answer)],
    " ",
  )
}

export function currentBranchCheckFailedProse(
  branch: string,
  reason: string,
): Prose {
  return ["dux could not check ", chip(branch), ` (${reason}), so it will be kept.`]
}

/** Mirrors dux-core's `protected_branches_prose`. */
export function protectedBranchesProse(branches: string[]): Prose {
  return [
    ...nameList(branches, " and "),
    branches.length === 1
      ? " is the project's own branch, so dux keeps it."
      : " are the project's own branches, so dux keeps them.",
  ]
}

/** Mirrors dux-core's `NotLooked`: the folder dux does not look in, and why. */
export interface NotLooked {
  folder: string
  why: "replaced" | "record_unread"
}

export type UncommittedAnswer =
  | { count: number }
  | { failed: CheckFailureReason }
  | { unlooked: NotLooked }

/** Mirrors dux-core's `worktree_unlooked_prose`. */
export function worktreeUnlookedProse(unlooked: NotLooked): Prose {
  return [
    "dux does not look in the folder at ",
    chip(unlooked.folder),
    unlooked.why === "replaced"
      ? " because it cannot confirm it is the one it made, and deleting the agent leaves that folder as it is."
      : " while it cannot read its record of this agent's worktree.",
  ]
}

/** Mirrors dux-core's `worktree_files_checking_prose`. */
export function worktreeFilesCheckingProse(agent: string): Prose {
  return ["Looking for uncommitted files in ", chip(agent), "…"]
}

/** Mirrors dux-core's `worktree_files_prose`; returns `null` when count is 0. */
export function worktreeFilesProse(
  agent: string,
  answer: UncommittedAnswer,
): Prose | null {
  if ("unlooked" in answer) return worktreeUnlookedProse(answer.unlooked)
  if ("failed" in answer) {
    if (typeof answer.failed === "string") {
      return [
        "dux could not look for uncommitted files in ",
        chip(agent),
        ` (${answer.failed}); check it before deleting it.`,
      ]
    }
    return joinProse(
      [
        ["dux could not look for uncommitted files in ", chip(agent), "; check it before deleting it."],
        endProse(answer.failed.answer),
      ],
      " ",
    )
  }
  if (answer.count === 0) return null
  return answer.count === 1
    ? ["1 file in ", chip(agent), " isn't committed and will be deleted."]
    : [
        `${answer.count} files in `,
        chip(agent),
        " aren't committed and will be deleted.",
      ]
}

/** Treats a missing count and missing error as a failed check rather than a clean worktree. */
export function uncommittedAnswer(
  count: number | null,
  error: string | null,
  unlooked?: NotLooked | null,
): UncommittedAnswer {
  if (typeof count === "number") return { count }
  if (unlooked) return { unlooked }
  return { failed: error ?? "no count came back" }
}

export function worktreeFilesNote(
  agent: string,
  answer: UncommittedAnswer | null,
): { prose: Prose; tone: "quiet" | "warning" | "failed" } | null {
  if (answer === null)
    return { prose: worktreeFilesCheckingProse(agent), tone: "quiet" }
  const prose = worktreeFilesProse(agent, answer)
  if (prose === null) return null
  if ("unlooked" in answer) return { prose, tone: "quiet" }
  return { prose, tone: "failed" in answer ? "failed" : "warning" }
}

/** Mirrors dux-core's `folder_box_label_prose`. */
export function folderBoxLabelProse(folderLabel: string): Prose {
  return ["Also delete its folder ", chip(folderLabel)]
}

/** Mirrors dux-core's `persons_worktree_stays_prose`: the worktree the person
 * made and its branch stay; with no branch, only the worktree is named. */
export function personsWorktreeStaysProse(worktreeLabel: string, branch: string): Prose {
  if (branch === "") {
    return ["Its worktree ", chip(worktreeLabel), " stays as it is: you made it, and dux never removes it."]
  }
  return [
    "Its worktree ",
    chip(worktreeLabel),
    " and its branch ",
    chip(branch),
    " stay as they are: you made them, and dux never removes either.",
  ]
}

/** Mirrors dux-core's `folder_kept_for_agent_prose`. */
export function folderKeptForAgentProse(folderLabel: string, agent: string): Prose {
  return ["Its folder ", chip(folderLabel), " stays, because agent ", chip(agent), " also uses it."]
}

/** Mirrors dux-core's `folder_files_prose`; returns `null` if empty, missing, or pending. */
export function folderFilesProse(files: FolderFilesReply["files"] | undefined): Prose | null {
  if (files === null || files === undefined) return null
  switch (files.state) {
    case "counted":
      if (files.count === 0) return null
      return [
        files.count === 1
          ? "The folder holds 1 file. It will be deleted with the folder."
          : `The folder holds ${files.count} files. They will be deleted with it.`,
      ]
    case "missing":
      return null
    case "unreadable":
      return ["dux could not count the files in the folder. Everything in it will be deleted with it."]
    default:
      return assertNever(files)
  }
}
