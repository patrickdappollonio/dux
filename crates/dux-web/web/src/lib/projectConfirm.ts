// Confirmation prose for deleting or removing a project; mirrors dux-core's `project_prose`
// and is pinned by `crates/dux-core/tests/fixtures/prose_cross_language.json`.

import { formatRegularCount } from "./formatRegularCount"
import { type Prose, quotedChip } from "./prose"

function project(name: string | undefined): Prose {
  return name !== undefined ? [quotedChip(name)] : ["this project"]
}

export function deleteProjectProse(
  name: string | undefined,
  agentCount: number,
): Prose {
  const cascade =
    agentCount > 0
      ? `, its ${formatRegularCount(agentCount, "agent")}, and ${
          agentCount === 1 ? "its worktree" : "their worktrees"
        } on disk`
      : ""
  return [
    "This deletes ",
    ...project(name),
    `${cascade} from dux. This is irreversible. The source checkout is kept.`,
  ]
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
