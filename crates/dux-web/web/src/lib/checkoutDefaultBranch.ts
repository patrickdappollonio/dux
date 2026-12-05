import { type Prose, quotedChip } from "./prose"

/** Mirrors dux-core's `checkout_default_branch_confirm_prose` (pinned by
 * `crates/dux-core/tests/fixtures/prose_cross_language.json`). */
export function checkoutDefaultBranchProse(
  projectName: string,
  leadingBranch: string | null,
): Prose {
  const lead: Prose = [
    "This switches the source checkout for ",
    quotedChip(projectName),
    " back to its default branch, moving HEAD in the shared repository.",
  ]
  if (leadingBranch) {
    return [
      ...lead,
      " New worktrees branch from ",
      quotedChip(leadingBranch),
      " now. After the checkout, they branch from the default branch.",
    ]
  }
  return [
    ...lead,
    " After the checkout, new worktrees branch from the default branch.",
  ]
}
