// Branch-warning sentences mirror dux-core's add_project_prose.rs (pinned by
// prose_cross_language.json); embedded `\n` wraps TUI lines and renders as space in HTML.

import { chip, type Prose, proseText, quotedChip } from "./prose"
import type { BranchWarningView, InspectKind } from "./types"

export type WorktreeNoteTone = "neutral" | "warning"

export interface BranchWarningCopy {
  message: string
  messageProse: Prose
  worktreeNote: string
  worktreeNoteProse: Prose
  worktreeTone: WorktreeNoteTone
  heuristicNote: string | null
  canCheckoutDefault: boolean
  defaultBranch: string | null
}

/** The warning's headline: `defaultBranch` null means dux could not identify one. */
export function branchWarningProse(
  currentBranch: string,
  defaultBranch: string | null,
): Prose {
  return defaultBranch !== null
    ? [
        "This repository is on branch ",
        chip(currentBranch),
        ", but the\nremote default branch is ",
        chip(defaultBranch),
        ".",
      ]
    : [
        "This repository is on branch ",
        chip(currentBranch),
        ",\nwhich doesn't appear to be the main branch.",
      ]
}

export function worktreeBaseNoteProse(branch: string): Prose {
  return ["New worktrees will branch from ", quotedChip(branch), "."]
}

export const HEURISTIC_BRANCH_NOTE_PROSE: Prose = [
  "Dux can't confidently identify this repo's default\nbranch, so it won't change branches for you.",
]

/** Maps a branch warning and checkout toggle to dialog copy, mirroring the TUI's
 *  `ConfirmNonDefaultBranch` and `dux-core`'s `project_base_at_add` rule. */
export function branchWarningCopy(
  warning: BranchWarningView,
  currentBranch: string,
  checkoutSelected: boolean,
): BranchWarningCopy {
  if (warning.kind === "known") {
    const fromDefault = checkoutSelected
    const messageProse = branchWarningProse(currentBranch, warning.default_branch)
    const worktreeNoteProse = worktreeBaseNoteProse(
      fromDefault ? warning.default_branch : currentBranch,
    )
    return {
      message: proseText(messageProse),
      messageProse,
      worktreeNote: proseText(worktreeNoteProse),
      worktreeNoteProse,
      worktreeTone: fromDefault ? "neutral" : "warning",
      heuristicNote: null,
      canCheckoutDefault: true,
      defaultBranch: warning.default_branch,
    }
  }
  const messageProse = branchWarningProse(currentBranch, null)
  const worktreeNoteProse = worktreeBaseNoteProse(currentBranch)
  return {
    message: proseText(messageProse),
    messageProse,
    worktreeNote: proseText(worktreeNoteProse),
    worktreeNoteProse,
    worktreeTone: "warning",
    heuristicNote: proseText(HEURISTIC_BRANCH_NOTE_PROSE),
    canCheckoutDefault: false,
    defaultBranch: null,
  }
}

export interface NoCommitsCopy {
  message: string
  note: string
}

export function noCommitsCopy(): NoCommitsCopy {
  return {
    message:
      "This repository has no commits yet, so agents can't branch worktrees from it.",
    note: "Dux will make an empty initial commit; your existing files are left untouched (untracked).",
  }
}

export interface InitRepoCopy {
  message: string
  note: string
  noteProse: Prose
}

export function initRepoCopy(candidates: string[]): InitRepoCopy {
  const seedClause: Prose =
    candidates.length > 0
      ? [
          ", seed a starter .gitignore covering ",
          ...candidates.flatMap((candidate, index): Prose =>
            index === 0 ? [chip(candidate)] : [", ", chip(candidate)],
          ),
          ",",
        ]
      : []
  const noteProse: Prose = [
    "Dux will run git init",
    ...seedClause,
    " and make an empty initial commit; your existing files are left untouched (untracked).",
  ]
  return {
    message: "This folder is not a git repository.",
    note: proseText(noteProse),
    noteProse,
  }
}

export interface InsideRepoCopy {
  message: string
  messageProse: Prose
}

/** Dialog copy when the folder sits inside a git repo (`root === null` for a git-internal dir). */
export function insideRepoCopy(root: string | null): InsideRepoCopy {
  const messageProse: Prose = root
    ? [
        "This folder is inside the git repository at ",
        chip(root),
        ". Add that repository instead.",
      ]
    : [
        "This folder is inside a git repository's internal directory. Add the repository itself instead.",
      ]
  return { message: proseText(messageProse), messageProse }
}

export type AddProjectAction =
  | "plain"
  | "checkout-default"
  | "initial-commit"
  | "init-repo"
  | "blocked"

export interface AddProjectPrimaryAction {
  action: AddProjectAction
  label: string
}

export function addProjectPrimaryAction(opts: {
  kind: InspectKind
  hasCommits: boolean
  willCheckout: boolean
  hasBranchWarning: boolean
}): AddProjectPrimaryAction {
  if (opts.kind === "repo_subdir") {
    return { action: "blocked", label: "Add project" }
  }
  if (opts.kind === "plain") {
    return { action: "init-repo", label: "Initialize Repository & Add" }
  }
  if (!opts.hasCommits) {
    return { action: "initial-commit", label: "Create Initial Commit & Add" }
  }
  if (opts.willCheckout) {
    return { action: "checkout-default", label: "Check Out & Add" }
  }
  if (opts.hasBranchWarning) {
    return { action: "plain", label: "Add Anyway" }
  }
  return { action: "plain", label: "Add project" }
}
