// The view model omits the leading branch name, so the non-leading tooltip cannot name it.

import type { ProjectView } from "./types"

export interface ProjectBranchDisplay {
  branch: string
  warn: boolean
  tooltip: string | null
}

export function projectBranchDisplay(
  project: Pick<ProjectView, "current_branch" | "branch_status">,
): ProjectBranchDisplay | null {
  const branch = project.current_branch.trim()
  if (branch === "") return null
  const warn = project.branch_status === "not_leading"
  return {
    branch,
    warn,
    tooltip: warn
      ? `On ${branch}: this doesn't appear to be the project's leading branch.`
      : null,
  }
}
