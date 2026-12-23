// Confirmation prose for deleting or removing a project; mirrors dux-core's `project_prose`
// and is pinned by `crates/dux-core/tests/fixtures/prose_cross_language.json`.

import type { UnpushedAnswer } from "./deleteAgent"
import { formatRegularCount } from "./formatRegularCount"
import { type Prose, chip, joinProse, quotedChip } from "./prose"

function project(name: string | undefined): Prose {
  return name !== undefined ? [quotedChip(name)] : ["this project"]
}

/** What deleting a project does with its agents' worktrees (mirrors
 * `ProjectWorktrees`), each worktree by the label the sentence names it by. */
export interface ProjectWorktreeLabels {
  /** dux's worktrees the delete removes. */
  removed: readonly string[]
  /** dux's worktrees it keeps, as one the person made is inside each. */
  holding: readonly string[]
  /** The person's worktrees the project's agents run in. */
  persons: readonly string[]
  /** dux's worktrees it keeps, as another worktree is inside each. */
  holding_others: readonly string[]
}

/** How many paths a sentence names before it counts the rest; mirrors `PATHS_NAMED`. */
const PATHS_NAMED = 3

/** Mirrors `listed_paths`: `A`, `A and B`, `A, B and C`, or the first ones and `and N more`. */
function listedPaths(paths: readonly string[]): Prose {
  const shown = paths.slice(0, PATHS_NAMED)
  const more = paths.length - shown.length
  const out: Prose[] = shown.map((path, index) => {
    const before = index === 0 ? "" : index === shown.length - 1 && more === 0 ? " and " : ", "
    return [before, chip(path)]
  })
  if (more > 0) out.push([` and ${more} more`])
  return joinProse(out, "")
}

function keepsAny(worktrees: ProjectWorktreeLabels): boolean {
  return (
    worktrees.holding.length > 0 ||
    worktrees.persons.length > 0 ||
    worktrees.holding_others.length > 0
  )
}

function deletesProse(name: string | undefined, cascade: string): Prose {
  return [
    "This deletes ",
    ...project(name),
    `${cascade} from dux. This is irreversible. The source checkout is kept.`,
  ]
}

/** The description of the delete: what goes from dux, with the worktrees
 * left to the callout (`deleteProjectGoingProse`) whenever any stays. With
 * `worktrees` null, git has not answered, so no worktree is claimed. Mirrors
 * `delete_project_description_prose`. */
export function deleteProjectDescriptionProse(
  name: string | undefined,
  agentCount: number,
  worktrees: ProjectWorktreeLabels | null,
): Prose {
  const agents = formatRegularCount(agentCount, "agent")
  const cascade =
    agentCount === 0
      ? ""
      : worktrees === null || worktrees.removed.length === 0 || keepsAny(worktrees)
        ? ` and its ${agents}`
        : `, its ${agents}, and ${agentCount === 1 ? "its worktree" : "their worktrees"} on disk`
  return deletesProse(name, cascade)
}

/** The callout's lead: how many of dux's worktrees the delete removes, or null when none. */
export function deleteProjectGoingProse(removed: number): Prose | null {
  if (removed === 0) return null
  return [`${formatRegularCount(removed, "worktree")} dux made ${removed === 1 ? "is" : "are"} deleted.`]
}

/** The sentences of the "delete project?" body that name the worktrees the delete keeps, one each. */
export function deleteProjectKeptProse(worktrees: ProjectWorktreeLabels): Prose[] {
  const out: Prose[] = []
  if (worktrees.persons.length > 0) {
    const one = worktrees.persons.length === 1
    out.push(
      joinProse(
        [
          [`The ${one ? "worktree" : "worktrees"} you made at `],
          listedPaths(worktrees.persons),
          [one ? " stays as it is." : " stay as they are."],
        ],
        "",
      ),
    )
  }
  const kept = (paths: readonly string[], holdsOne: string, holdMany: string) => {
    if (paths.length === 0) return
    const one = paths.length === 1
    out.push(
      joinProse(
        [[`The ${one ? "worktree" : "worktrees"} at `], listedPaths(paths), [one ? holdsOne : holdMany]],
        "",
      ),
    )
  }
  kept(worktrees.holding, ", which holds one you made, is kept too.", ", which hold ones you made, are kept too.")
  kept(
    worktrees.holding_others,
    ", which holds another worktree, is kept too.",
    ", which hold other worktrees, are kept too.",
  )
  return out
}

/** What the dialog says while git has not said which worktrees go and which
 * commits go with them; mirrors `delete_project_asking_git_prose`. */
export function deleteProjectAskingGitProse(): Prose {
  return ["Asking git which worktrees this delete removes and which commits go with them\u2026"]
}

/** Why the dialog takes no confirm yet; mirrors `delete_project_still_asking_prose`. */
export function deleteProjectStillAskingProse(): Prose {
  return [
    "dux is still asking git which worktrees this delete removes and which commits go with them; confirm once it has answered.",
  ]
}

/** What the dialog says when git could not be asked, before the reason;
 * mirrors `delete_project_plan_failed_prose`. */
export function deleteProjectPlanFailedProse(): Prose {
  return ["dux could not ask git which worktrees this delete removes and which commits go with them."]
}

/** What a project delete loses in commits with `agent`'s branches, or null
 * when git counted none; mirrors `project_lost_commits_prose`. */
export function projectLostCommitsProse(agent: string, lost: UnpushedAnswer): Prose | null {
  if ("failed" in lost) {
    return [
      "dux could not count the commits in ",
      chip(agent),
      ` that are on no branch that stays (${lost.failed}); check its branches before deleting the project.`,
    ]
  }
  if (lost.count === 0) return null
  const lead = lost.count === 1 ? "1 commit in " : `${lost.count} commits in `
  const verb = lost.count === 1 ? " is" : " are"
  const tail = lost.has_remote_refs
    ? " on no branch that stays and on no remote, and will be deleted."
    : " on no branch that stays and will be deleted; this repository has no remote."
  return [lead, chip(agent), `${verb}${tail}`]
}

export function removeProjectProse(
  name: string | undefined,
  agentCount: number,
): Prose {
  const agents =
    agentCount > 0 ? ` and deletes its ${formatRegularCount(agentCount, "agent")}` : ""
  return [
    "This removes ",
    ...project(name),
    `${agents} from dux. Worktrees on disk are kept.`,
  ]
}
