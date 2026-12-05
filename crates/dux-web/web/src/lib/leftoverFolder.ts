// Worktree manager left-over folder delete dialog copy, mirroring `dux_core::leftover_folders`.
// Wording parity with the TUI is pinned by the shared prose fixture.

import { chip, type Prose } from "@/lib/prose"
import { singleQuoted } from "@/lib/shellQuote"
import type {
  LeftoverFolderView,
  LeftoverFolderWire,
  UndeletableBranchView,
} from "@/lib/types"

const KNOWN_WHYS: ReadonlySet<string> = new Set<UndeletableBranchView["why"]>([
  "no_commit",
  "checked_out",
  "moved",
  "unchecked",
])

// Backfills fields omitted by older servers and maps unknown `why` values to `"unchecked"`.
export function normalizeLeftover(wire: LeftoverFolderWire): LeftoverFolderView {
  return {
    ...wire,
    undeletable: (wire.undeletable ?? []).map((branch) =>
      KNOWN_WHYS.has(branch.why)
        ? branch
        : { name: branch.name, why: "unchecked", reason: String(branch.why) },
    ),
    left_by:
      wire.left_by ?? (wire.branch_provenance === null ? "manager" : "agent"),
    offers_delete:
      wire.offers_delete ?? (wire.folder_present || wire.branches.length > 0),
  }
}

function namesProse(names: readonly string[]): Prose {
  return names.flatMap((name, index): Prose => {
    if (index === 0) return [chip(name)]
    return [index + 1 === names.length ? " and " : ", ", chip(name)]
  })
}

export function leftoverDeleteTitle(
  folderPresent: boolean,
  branchCount: number,
): string {
  if (folderPresent) return "Delete the left-over folder?"
  return branchCount === 1
    ? "Delete the kept branch?"
    : "Delete the kept branches?"
}

export function leftoverDeleteBodyProse(
  path: string,
  folderPresent: boolean,
  leftByAgent: boolean,
): Prose {
  if (!folderPresent) {
    return [
      "The left-over folder at ",
      chip(path),
      " is already gone, so nothing is deleted from disk.",
    ]
  }
  return [
    chip(path),
    ` and everything in it will be deleted from disk. Something was still writing into it when its ${leftByAgent ? "agent was deleted" : "worktree was removed"}; stop it first, or the delete fails again. This cannot be undone: dux has no trash.`,
  ]
}

export function leftoverBranchFateProse(
  branches: readonly string[],
  willDelete: boolean,
  folderPresent: boolean,
): Prose {
  const one = branches.length === 1
  const fate = !willDelete
    ? one
      ? " is kept."
      : " are kept."
    : `${folderPresent ? " will be deleted with it" : " will be deleted"}, unless ${one ? "it has" : "they have"} moved since the folder was left behind.`
  return [one ? "The branch " : "The branches ", ...namesProse(branches), fate]
}

export function leftoverKeptBranchProse(branch: UndeletableBranchView): Prose {
  const command = chip(`git branch -D ${singleQuoted(branch.name)}`)
  const lead: Prose = ["The branch ", chip(branch.name), " is kept: "]
  switch (branch.why) {
    case "no_commit":
      return [
        ...lead,
        "dux has no record of the commit it was on when the folder was left behind. Delete it yourself with ",
        command,
        ".",
      ]
    case "checked_out":
      return [
        ...lead,
        "it is checked out in ",
        chip(branch.path ?? ""),
        ". Delete it yourself with ",
        command,
        " once it is not.",
      ]
    case "moved":
      return [
        ...lead,
        "it has moved since the folder was left behind. Delete it yourself with ",
        command,
        ".",
      ]
    case "unchecked":
      return [
        ...lead,
        `git could not check it (${branch.reason ?? ""}). Delete it yourself with `,
        command,
        ".",
      ]
  }
}
