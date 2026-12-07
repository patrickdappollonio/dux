// Shared discard/stage outcome prose for single-row and bulk toasts; single-row
// sentences mirror `DiscardFile` in dux-core's `engine::command`, with file counts added.

import {
  changedFileCount,
  countWords,
  fileStatusMeta,
  deletableFileCount,
  isFolderRow,
  joinWords,
  onlyRepositoriesWords,
} from "@/lib/changedFiles"
import type { DiscardConfirmation, LeftOut } from "@/lib/git"
import { chip, joinProse, prose, type Prose } from "@/lib/prose"
import type { ChangedFileView } from "@/lib/types"

/** Sentence for repositories/worktrees skipped by a stage, mirroring the TUI; null if none. */
export function leftOutNotice(report: LeftOut): string | null {
  const repositories = report.left_out_repositories ?? 0
  const worktrees = report.left_out_worktrees ?? 0
  if (repositories + worktrees === 0) return null
  const parts: string[] = []
  if (repositories > 0) {
    parts.push(countWords(repositories, "nested repository", "nested repositories"))
  }
  if (worktrees > 0) {
    parts.push(
      countWords(worktrees, "worktree of this repository", "worktrees of this repository"),
    )
  }
  return `Staged without the repositories inside: left out ${joinWords(parts)}, which staging would record as links to repositories, not as files.`
}

export function selectedFileCount(
  paths: ReadonlySet<string>,
  files: readonly ChangedFileView[],
  // Rows the act would leave out (see `discardActsOn`, `stageActsOn`) are
  // not counted at all.
  actsOn: (file: ChangedFileView) => boolean = () => true,
): number {
  if (paths.size === 0) return 0
  let count = 0
  let found = 0
  for (const file of files) {
    if (!paths.has(file.path)) continue
    found += 1
    if (actsOn(file)) count += changedFileCount(file)
  }
  // Checked paths missing from the current list still count as 1 each.
  return count + (paths.size - found)
}

export function discardConfirmation(row: ChangedFileView): DiscardConfirmation {
  if (row.kind === "directory") return { kind: row.kind, files: deletableFileCount(row) }
  return { kind: row.kind ?? "file" }
}

/** Toast prose for a completed discard; server `deleted` counts override
 * row counts in case a folder changed while the dialog was open. */
export function discardOutcome(
  rows: readonly ChangedFileView[],
  deleted: Readonly<Record<string, number>> = {},
): Prose {
  const went = (row: ChangedFileView) =>
    row.kind === "directory" ? (deleted[row.path] ?? deletableFileCount(row)) : changedFileCount(row)
  if (rows.length === 1) return oneRow(rows[0]!, went(rows[0]!))
  let files = 0
  let repositories = 0
  let folders = 0
  for (const row of rows) {
    if (row.kind === "nested_repository") {
      repositories += 1
      continue
    }
    if (row.kind === "directory") folders += 1
    files += went(row)
  }
  const parts: string[] = []
  if (files > 0) parts.push(`Discarded the changes to ${countWords(files, "file", "files")}`)
  if (repositories > 0) {
    const what = countWords(repositories, "repository of its own", "repositories of their own")
    const their = repositories === 1 ? "its" : "their"
    parts.push(
      files > 0
        ? `deleted ${what} with ${their} history`
        : `Deleted ${what} with ${their} history`,
    )
  }
  let sentence = `${parts.join(", and ")}.`
  if (folders > 0) {
    sentence +=
      " Files the repository ignores and repositories of their own inside the folders are kept."
  }
  return prose`${sentence}`
}

function oneRow(row: ChangedFileView, went: number): Prose {
  switch (row.kind) {
    case "directory":
      return prose`Deleted the untracked files in ${chip(`${row.path}/`)} (${countWords(
        went,
        "file",
        "files",
      )}); files the repository ignores and repositories of their own inside it are kept.`
    case "nested_repository":
      return prose`Deleted ${chip(`${row.path}/`)}, a repository of its own, with its history.`
    case "linked_worktree":
    case undefined:
      break
  }
  if (fileStatusMeta(row.status).kind === "untracked") {
    return prose`Deleted the untracked file ${chip(row.path)}.`
  }
  return prose`Discarded the unstaged changes to ${chip(row.path)}. Staged changes, if any, are kept.`
}

/** Human phrase for selected plain-folder entries (files and/or folders), with no git words. */
export function plainTargetsWords(files: number, folders: number): string {
  const parts: string[] = []
  if (files > 0) parts.push(countWords(files, "file", "files"))
  if (folders > 0) parts.push(countWords(folders, "folder", "folders"))
  return parts.length > 0 ? joinWords(parts) : countWords(0, "file", "files")
}

/** What a plain-folder discard removes, named the way the dialog and the toast name it. */
export type PlainDiscardTarget =
  | { kind: "one"; name: string }
  | { kind: "many"; files: number; folders: number }

/** The confirmation's title for a plain-folder discard, mirrored in dux-core. */
export function plainDiscardTitle(target: PlainDiscardTarget): Prose {
  if (target.kind === "one") return prose`Discard ${chip(target.name)}?`
  return prose`Discard ${plainTargetsWords(target.files, target.folders)}?`
}

/** The confirmation's body for a plain-folder discard, mirrored in dux-core. */
export function plainDiscardBody(target: PlainDiscardTarget): Prose {
  if (target.kind === "one") {
    return prose`${chip(target.name)} will be permanently DELETED from disk. This action cannot be undone.`
  }
  return prose`${plainTargetsWords(target.files, target.folders)} will be permanently DELETED from disk. This action cannot be undone.`
}

/** The sentence that confirms a plain-folder discard deleted what it named, mirrored in dux-core. */
export function plainDiscardDone(target: PlainDiscardTarget): Prose {
  if (target.kind === "one") return prose`Deleted ${chip(target.name)} from disk.`
  return prose`Deleted ${plainTargetsWords(target.files, target.folders)} from disk.`
}

/** Title, body prose, and confirm button label for discarding a single entry by name. */
export function singleDiscardCopy(
  row: ChangedFileView,
  options: { plainFolder: boolean; untracked?: boolean },
): { title: Prose; body: Prose; confirmLabel: "Delete" | "Discard" } {
  const path = row.path
  const kind = row.kind
  if (options.plainFolder) {
    const name = isFolderRow(row) ? `${path}/` : path
    return {
      title: plainDiscardTitle({ kind: "one", name }),
      body: plainDiscardBody({ kind: "one", name }),
      confirmLabel: "Discard",
    }
  }
  const untracked = options.untracked ?? fileStatusMeta(row.status).kind === "untracked"
  const confirmLabel = kind ? "Delete" : "Discard"
  if (kind === "directory") {
    const parts: Prose[] = [
      prose`The ${countWords(deletableFileCount(row), "file", "files")} inside ${chip(`${path}/`)} will be permanently DELETED from disk. Files the repository ignores inside it are kept.`,
    ]
    const bareKept = bareRepositoriesKept(
      row.bare_repositories ?? [],
      row.files_in_bare_repositories ?? 0,
      "it",
    )
    if (bareKept) parts.push(bareKept)
    if ((row.nested_repositories ?? 0) > 0) {
      parts.push(
        prose`The ${countWords(
          row.nested_repositories ?? 0,
          "nested repository",
          "nested repositories",
        )} inside it ${row.nested_repositories === 1 ? "is" : "are"} kept.`,
      )
    }
    if ((row.linked_worktrees ?? 0) > 0) {
      parts.push(
        prose`The ${countWords(
          row.linked_worktrees ?? 0,
          "worktree of this repository",
          "worktrees of this repository",
        )} inside it ${row.linked_worktrees === 1 ? "is" : "are"} kept.`,
      )
    }
    parts.push(prose`This action cannot be undone.`)
    return {
      title: prose`Delete the untracked folder ${chip(`${path}/`)}?`,
      body: joinProse(parts, " "),
      confirmLabel,
    }
  }
  if (kind === "nested_repository") {
    return {
      title: prose`Delete ${chip(`${path}/`)}?`,
      body: prose`${chip(`${path}/`)} is a repository of its own. Deleting it removes the whole repository, including its history and any commits not pushed anywhere else. This action cannot be undone.`,
      confirmLabel,
    }
  }
  if (untracked) {
    return {
      title: prose`Discard changes to ${chip(path)}?`,
      body: prose`${chip(path)} is untracked and will be permanently DELETED from disk. This action cannot be undone.`,
      confirmLabel,
    }
  }
  return {
    title: prose`Discard changes to ${chip(path)}?`,
    body: prose`All changes to ${chip(path)} will be restored to its last committed state. This action cannot be undone.`,
    confirmLabel,
  }
}

/** The refusal for a discard asked of a folder the pane does not list, mirrored in dux-core. */
export function plainDiscardRefusal(): Prose {
  return prose`dux only discards files from this pane in a standalone folder it created that has no git repository.`
}

/** Toast prose for a completed plain-folder discard (delete from disk, no git words). */
export function plainDiscardOutcome(rows: readonly ChangedFileView[]): Prose {
  if (rows.length === 1) {
    const row = rows[0]!
    const name = isFolderRow(row) ? `${row.path}/` : row.path
    return plainDiscardDone({ kind: "one", name })
  }
  let files = 0
  let folders = 0
  for (const row of rows) {
    if (isFolderRow(row)) folders += 1
    else files += 1
  }
  return plainDiscardDone({ kind: "many", files, folders })
}

// Why a discard leaves this row out, or null when it acts on it. The same
// rule as `discardActsOn`, worded for the dialog that lists what it skipped.
export function discardLeftOutReason(file: ChangedFileView): Prose | null {
  if (file.kind === "linked_worktree") {
    return prose`${chip(`${file.path}/`)} is a worktree of this repository, which the worktree manager removes`
  }
  if (file.kind === "directory" && file.file_count !== undefined && deletableFileCount(file) === 0) {
    return prose`${chip(`${file.path}/`)} holds ${onlyRepositoriesWords(file)}, which a delete keeps`
  }
  return null
}

function whatItIs(file: ChangedFileView): string {
  switch (file.kind) {
    case "directory":
      return "an ordinary folder"
    case "nested_repository":
      return "a repository of its own, with a history"
    case "linked_worktree":
      return "a worktree of this repository"
    case "symlink":
      return "a symbolic link"
    case undefined:
      return "a file"
  }
}

export function changedWhileOpen(before: ChangedFileView, now: ChangedFileView): Prose {
  const name = isFolderRow(before) || isFolderRow(now) ? `${before.path}/` : before.path
  const what =
    now.kind === before.kind
      ? `it now holds ${countWords(deletableFileCount(now), "file", "files")}`
      : `it is now ${whatItIs(now)}`
  return prose`${chip(name)} changed while the dialog was open: ${what}. Nothing was deleted; look at it again before deleting it.`
}

// Invalidates confirmation if kind changed or a folder gained files; a shrunk
// folder still deletes less than confirmed and the server reports the actual count.
export function changedSinceOpened(before: ChangedFileView, now: ChangedFileView): boolean {
  if (now.kind !== before.kind) return true
  return now.kind === "directory" && deletableFileCount(now) > deletableFileCount(before)
}

export function firstChangedKind(
  openedOn: readonly ChangedFileView[],
  live: readonly ChangedFileView[],
): { before: ChangedFileView; now: ChangedFileView } | null {
  if (openedOn.length === 0) return null
  const byPath = new Map(live.map((row) => [row.path, row]))
  for (const before of openedOn) {
    const now = byPath.get(before.path)
    if (now !== undefined && changedSinceOpened(before, now)) return { before, now }
  }
  return null
}

// Names bare repositories kept on folder delete (git counts their files in the row).
export function bareRepositoriesKept(
  bare: readonly string[],
  files: number,
  where: "it" | "them",
): Prose | null {
  if (bare.length === 0) return null
  const NAMED = 3
  const one = bare.length === 1
  const names = bare.slice(0, NAMED).map((path) => [chip(`${path}/`)] as Prose)
  const more = bare.length > NAMED ? [[`${bare.length - NAMED} more`] as Prose] : []
  const listed = [...names, ...more]
  const joined =
    listed.length === 1
      ? listed[0]!
      : joinProse(
          [joinProse(listed.slice(0, -1), ", "), listed[listed.length - 1]!],
          " and ",
        )
  return prose`The bare ${one ? "repository" : "repositories"} ${joined} inside ${where} ${
    one ? "is" : "are"
  } kept, with the ${countWords(files, "file", "files")} ${one ? "it holds" : "they hold"}.`
}

// Why a stage leaves `file` out, the stage twin of `discardLeftOutReason`, or
// null when a stage acts on it. The same rule as `stageActsOn`.
export function stageLeftOutReason(file: ChangedFileView): Prose | null {
  if (file.kind === "linked_worktree") {
    return prose`${chip(`${file.path}/`)} is a worktree of this repository, which staging would record as a link`
  }
  if (file.kind === "directory" && (file.file_count ?? 0) === 0) {
    return prose`${chip(`${file.path}/`)} holds ${onlyRepositoriesWords(file)}, which staging a folder leaves out`
  }
  return null
}

export function bulkLeftOutNotice(reasons: readonly Prose[]): Prose | null {
  if (reasons.length === 0) return null
  return prose`${reasons.length} selected ${reasons.length === 1 ? "row was" : "rows were"} left out: ${joinProse(
    reasons,
    "; ",
  )}.`
}
