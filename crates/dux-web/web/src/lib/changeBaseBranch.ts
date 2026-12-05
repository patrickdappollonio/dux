import { type Prose, quotedChip } from "./prose"

/** Confirmation prose for switching a project's base branch (`from` is `ProjectView.leading_branch` or null).
 *  Mirrors `dux-core`'s `change_base_branch_confirm_prose`, pinned by `prose_cross_language.json`. */
export function changeBaseBranchProse(
  projectName: string,
  from: string | null,
  to: string,
): Prose {
  const lead: Prose = [
    "This switches the source checkout for ",
    quotedChip(projectName),
    " to ",
    quotedChip(to),
    ", moving HEAD in the shared repository.",
  ]
  if (from === to) {
    return [
      ...lead,
      " New worktrees already branch from ",
      quotedChip(to),
      ", and still will after the switch.",
    ]
  }
  if (from) {
    return [
      ...lead,
      " New worktrees branch from ",
      quotedChip(from),
      " now. After the switch, they branch from ",
      quotedChip(to),
      ".",
    ]
  }
  return [
    ...lead,
    " The project has no base branch recorded yet. After the switch, new worktrees branch from ",
    quotedChip(to),
    ".",
  ]
}
