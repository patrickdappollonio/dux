// Delete-dialog copy for branch provenance warnings and the "also delete branch" checkbox.

import { chip, type Prose } from "@/lib/prose"

function existedBeforeSentence(provenance: string, subject: Prose): Prose {
  if (provenance === "adopted")
    return [...subject, " came with the worktree this agent adopted."]
  if (provenance === "unknown") return [...subject, " is not one dux created."]
  return [...subject, " existed before the agent."]
}

// With two branches, `branches[1]` is the agent's birth branch whose provenance is being described.
export function predatesSentence(
  provenance: string,
  branches: string[],
): Prose | null {
  if (provenance === "created") return null
  return existedBeforeSentence(
    provenance,
    branches.length > 1 ? [chip(branches[1])] : ["This branch"],
  )
}

export function branchCheckboxLabel(branches: string[]): Prose {
  if (branches.length === 0) return []
  if (branches.length === 1) return ["Also delete the branch ", chip(branches[0])]
  return [
    "Also delete the branches ",
    ...branches.flatMap((branch, index): Prose =>
      index === 0
        ? [chip(branch)]
        : [index === branches.length - 1 ? " and " : ", ", chip(branch)],
    ),
  ]
}
