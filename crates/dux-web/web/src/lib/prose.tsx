import { Fragment, type ReactNode } from "react"

import { InlineCode } from "@/components/ui/inline-code"
import { assertNever } from "@/lib/assertNever"
import { stripBidiControls } from "@/lib/bidi"
import type { MakerDoubt, WorktreeUnavailableView } from "@/lib/types"

// Structured prose segments so the web renders names as `InlineCode` chips without parsing strings.
// `quotedChip` wraps names in quotes in `proseText` (matching the TUI) while `renderProse` drops them.

export interface ProseName {
  name: string
  // The plain-text spelling wraps this name in straight double quotes.
  quoted: boolean
}

export type ProseSegment = string | ProseName

export type Prose = readonly ProseSegment[]

// Both builders strip bidi controls so untrusted names (branches, paths) cannot reorder surrounding prose,
// matching `dux_core::prose`.

export function chip(name: string): ProseName {
  return { name: stripBidiControls(name), quoted: false }
}

export function quotedChip(name: string): ProseName {
  return { name: stripBidiControls(name), quoted: true }
}

/** The plain-text spelling: what the terminal UI says, word for word. */
export function proseText(prose: Prose): string {
  return prose
    .map((segment) =>
      typeof segment === "string"
        ? segment
        : segment.quoted
          ? `"${segment.name}"`
          : segment.name,
    )
    .join("")
}

// Merges adjacent strings so structurally equivalent builders compare equal.
function pushSegment(out: ProseSegment[], segment: ProseSegment): void {
  if (typeof segment === "string") {
    if (segment === "") return
    const last = out.length - 1
    if (last >= 0 && typeof out[last] === "string") {
      out[last] = (out[last] as string) + segment
      return
    }
  }
  out.push(segment)
}

export type ProsePart = string | number | ProseName | Prose

/** Tagged template building a `Prose` array: `ProseName` becomes a chip, nested `Prose` splices in, other values stringify. */
export function prose(
  strings: TemplateStringsArray,
  ...values: ProsePart[]
): Prose {
  const out: ProseSegment[] = []
  strings.forEach((text, index) => {
    pushSegment(out, text)
    if (index >= values.length) return
    const value = values[index]
    if (Array.isArray(value)) {
      for (const segment of value as Prose) pushSegment(out, segment)
    } else if (typeof value === "object") {
      out.push(value as ProseName)
    } else {
      pushSegment(out, String(value))
    }
  })
  return out
}

export function joinProse(parts: readonly Prose[], separator: string): Prose {
  const out: ProseSegment[] = []
  parts.forEach((part, index) => {
    if (index > 0) pushSegment(out, separator)
    for (const segment of part) pushSegment(out, segment)
  })
  return out
}

export function endProse(sentence: Prose): Prose {
  const out = [...sentence]
  const last = out.length - 1
  if (last >= 0 && typeof out[last] === "string") {
    const trimmed = (out[last] as string).trimEnd()
    if (trimmed === "") out.pop()
    else out[last] = trimmed
  }
  if (out.length === 0) return out
  return /[.!?]$/.test(proseText(out)) ? out : joinProse([out, ["."]], "")
}

function isProseSegment(value: unknown): value is ProseSegment {
  if (typeof value === "string") return true
  if (typeof value !== "object" || value === null) return false
  const candidate = value as { name?: unknown; quoted?: unknown }
  return typeof candidate.name === "string" && typeof candidate.quoted === "boolean"
}

/** Validates wire status segments against `message`, falling back to plain text on mismatch;
 * strips bidi controls from both halves to guard against older servers. */
export function wireProse(message: string, segments: unknown): string | Prose {
  const plain = stripBidiControls(message)
  if (!Array.isArray(segments) || !segments.every(isProseSegment)) return plain
  const stripped: Prose = segments.map((segment) =>
    typeof segment === "string"
      ? stripBidiControls(segment)
      : { name: stripBidiControls(segment.name), quoted: segment.quoted },
  )
  if (proseText(stripped) === plain) return stripped
  console.warn("[dux] status parts do not spell their message; showing the plain text", {
    message,
    segments,
  })
  return plain
}

/** `breakAfterSlash` lets a long path in a name wrap after any slash, so a
 * break falls between its parts before one falls inside a part. */
export function renderProse(
  prose: Prose,
  { breakAfterSlash = false }: { breakAfterSlash?: boolean } = {},
): ReactNode[] {
  return prose.map((segment, index) =>
    typeof segment === "string" ? (
      segment
    ) : (
      <InlineCode key={index}>
        {breakAfterSlash ? slashBreaks(segment.name) : segment.name}
      </InlineCode>
    ),
  )
}

function slashBreaks(name: string): ReactNode[] {
  const parts = name.match(/[^/]*\/|[^/]+/g) ?? [name]
  return parts.map((part, index) => (
    <Fragment key={index}>
      {index > 0 ? <wbr /> : null}
      {part}
    </Fragment>
  ))
}

// Pull-request repository offers; mirrors `dux_core::prose` (pinned by `prose_cross_language.json`).

export function cloneOfferProse(repository: string, number: string | number): Prose {
  return prose`${chip(repository)} isn't a dux project yet. dux will clone it, add it as a project, and create the agent from pull request ${chip(`#${number}`)}.`
}

export function cloneOfferIncompleteProse(
  repository: string,
  number: string | number,
  summary: string,
): Prose {
  return prose`dux could not find a checked project for ${chip(repository)}. dux could not check every project (${summary}), so one of them may already be a checkout of it. dux will clone it, add it as a project, and create the agent from pull request ${chip(`#${number}`)}.`
}

export function addExistingOfferProse(
  folder: string,
  repository: string,
  number: string | number,
): Prose {
  return prose`${chip(folder)} is already a checkout of ${chip(repository)}. dux will add it as a project and create the agent from pull request ${chip(`#${number}`)}.`
}

// The create dialog's copy box, with the checkout's uncommitted file count once known;
// mirrors `dux_core::agent_job::copy_uncommitted_label` (pinned by `prose_cross_language.json`).
export function copyUncommittedLabelProse(uncommittedFiles: number | null): Prose {
  const label = "Copy uncommitted changes from the project checkout"
  if (uncommittedFiles === null || uncommittedFiles === 0) return [label]
  return [`${label} (${uncommittedFiles} ${uncommittedFiles === 1 ? "file" : "files"})`]
}

// The close-tab confirmation's conversation sentence; mirrors
// `dux_core::conversation::close_tab_conversation_prose` (pinned by `prose_cross_language.json`).
export function closeTabConversationProse(commandShown: boolean): Prose {
  return commandShown
    ? prose`The conversation stays in the CLI: once the tab closes, dux shows the command that opens it again.`
    : prose`The conversation stays in the CLI's own history, and a new tab starts fresh, so use the CLI's own history command to get back to it.`
}

// Terminal close confirmations; mirrors `dux_core::terminal_prose` (pinned by `prose_cross_language.json`).

export function closeTerminalProse(label: string, tabs: number): Prose {
  return tabs > 1 ? prose`Close all ${tabs} tabs of ${chip(label)}?` : prose`Close ${chip(label)}?`
}

// What the Changes pane says with no agent behind it; mirrors `dux_core::changes_empty_prose`
// (pinned by `prose_cross_language.json`).

export function changesEmptyTitleProse(why: "nothing" | "terminal"): Prose {
  return why === "terminal"
    ? prose`A terminal has no changes to show`
    : prose`No agent or terminal selected`
}

export function changesEmptyHintProse(): Prose {
  return prose`Select an agent to see its changes.`
}

// A closing terminal or tab's card, its force-stop confirmations and the whole
// row's close; mirrors `dux_core::closing_prose` (pinned by `prose_cross_language.json`).

type ClosingThing = { kind: "terminal"; label: string } | { kind: "tab"; label: string }

function closingStateProse(thing: ClosingThing, state: string): Prose {
  return thing.kind === "terminal"
    ? prose`${chip(thing.label)} ${state}: dux is waiting for its shell to exit.`
    : prose`The ${chip(thing.label)} tab ${state}: dux is waiting for its program to exit.`
}

/** What a closing terminal or tab's card says it waits for. */
export function closingCardProse(thing: ClosingThing): Prose {
  return closingStateProse(thing, "is closing")
}

/** What dux answers when anything but a force-stop is asked of a closing
 * terminal or tab. The browser shows the server's own sentence; this one is
 * built so the shared fixture pins both languages to the same words. */
export function alreadyClosingProse(thing: ClosingThing): Prose {
  return prose`${closingStateProse(thing, "is already closing")} Close it again to force-stop it now.`
}

/** The question of a force-stop of closing terminal `label`, and of the other
 * tabs of its row when it has `tabs` of them. */
export function forceStopTerminalProse(label: string, tabs: number): Prose {
  const others = tabs - 1
  if (others <= 0) return prose`Force-stop ${chip(label)}?`
  if (others === 1) return prose`Force-stop ${chip(label)} and its other tab?`
  return prose`Force-stop ${chip(label)} and its other ${others} tabs?`
}

export function forceStopTerminalWarningProse(): Prose {
  return prose`It is already closing. dux stops it now instead of waiting for it to exit, and anything still running in it is gone.`
}

/** The question of a force-stop of closing tab `label` of agent `agent`. */
export function forceStopTabProse(label: string, agent: string): Prose {
  return prose`Force-stop the ${chip(label)} tab on ${chip(agent)}?`
}

export function forceStopTabWarningProse(): Prose {
  return prose`It is already closing. dux stops its program now instead of waiting for it to exit.`
}

/** A whole row's close, of the `closing` tabs it force-stops. */
export function rowClosingTabsProse(closing: number): Prose {
  return closing === 1
    ? prose`One of them is already closing; closing the row force-stops it.`
    : prose`${closing} of them are already closing; closing the row force-stops them.`
}

export function terminalRunningProse(command: string, tab: string | null): Prose {
  return tab === null
    ? prose`${chip(command)} is running in this terminal and will be killed.`
    : prose`${chip(command)} is running in ${chip(tab)} and will be killed.`
}

// Search match lines; mirrors `dux_core::agent_search::match_line` (pinned by the shared search fixture).

export function pullRequestMatchProse(
  number: number,
  fromRepository: string | null,
  hidden: boolean,
  more: number,
): Prose {
  const from = fromRepository === null ? prose`` : prose` from ${chip(fromRepository)}`
  return prose`Pull request ${chip(`#${number}`)}${from}${hidden ? ", hidden" : ""}${more > 0 ? `, and ${more} more` : ""}`
}

export function ownRepositoryMatchProse(repository: string): Prose {
  return prose`Works in ${chip(repository)}`
}

export function pullRequestRepositoryMatchProse(repository: string): Prose {
  return prose`Has a pull request from ${chip(repository)}`
}

// The "Use Existing Branch" dialog's body; mirrors
// `dux_core::use_existing_branch_prose` (pinned by `prose_cross_language.json`).

export function attachBodyProse(
  branch: string,
  location: "remote" | "local",
): Prose {
  const where = location === "remote" ? "on the remote (origin)" : "locally"
  return prose`A branch named ${chip(branch)} already exists ${where}. Creating this agent will attach to that branch and adopt its history, not start a fresh branch. Continue, or cancel and pick a different name.`
}

// The note on an agent in the person's own worktree; mirrors
// `dux_core::project_browser::external_worktree_note_prose` (pinned by `prose_cross_language.json`).

export function externalWorktreeNoteProse(
  path: string,
  branch: string,
  startupCommand: string | null,
): Prose {
  const note = prose`Worktree ${chip(path)} and its branch ${quotedChip(branch)} are your own: dux did not create them and will not remove them. The agent works in the folder as it is, so anything else working there, such as another tool, an editor or an agent outside dux, would conflict with it.`
  return startupCommand !== null && startupCommand.trim() !== ""
    ? prose`${note} dux does not run the project's startup command in it; run the command yourself if the worktree needs it.`
    : note
}

// The held-back variables dialog; mirrors `dux_core::agent_environment`
// (pinned by `prose_cross_language.json`).

export function heldBackNothingRunningProse(): Prose {
  return prose`No tab of this agent is running, so nothing is held back right now. Start a tab to see what dux left out of its environment.`
}

export function heldBackFromTabProse(tab: string, held: readonly string[]): Prose {
  if (held.length === 0) return prose`Nothing was held back from ${chip(tab)}.`
  const count = held.length === 1 ? "1 variable" : `${held.length} variables`
  const names = held.map((name, index) => {
    const before = index === 0 ? "" : index === held.length - 1 ? " and " : ", "
    return prose`${before}${chip(name)}`
  })
  return prose`dux held back ${count} from ${chip(tab)}: ${joinProse(names, "")}.`
}

export function heldBackPassOneOnProse(): Prose {
  return prose`To pass one on, list its name in ${chip("passthrough")} under ${chip("[agent_environment]")} in ${chip("config.toml")}, then reopen the tab.`
}

// The caption of a worktree row that cannot take an agent; mirrors
// `dux_core::project_browser::worktree_unavailable_caption` (pinned by `prose_cross_language.json`).
export function worktreeUnavailableCaptionProse(reason: WorktreeUnavailableView): Prose {
  switch (reason.kind) {
    case "project_checkout":
      return prose`This is the project's own checkout.`
    case "other_project_checkout":
      return prose`This is the checkout of project ${quotedChip(reason.name)}.`
    case "main_working_tree":
      return prose`This is the repository's main working tree.`
    case "held_by_agent":
      return prose`Agent ${quotedChip(reason.name)} already works in it.`
    case "outside_project_folder":
      return prose`dux made it, but outside its worktree folder for this project.`
    case "maker_unknown":
      return makerDoubtCaptionProse(reason.doubt)
    case "folder_gone":
      return prose`Its folder is gone.`
    case "no_branch":
      return prose`It has no branch checked out.`
    default:
      return assertNever(reason)
  }
}

// Why dux cannot tell who made a worktree, as the caption of its row.
export function makerDoubtCaptionProse(doubt: MakerDoubt): Prose {
  switch (doubt) {
    case "in_dux_folder":
      return prose`dux cannot tell who made it: it is in dux's own worktree folder, and dux has no record of making it.`
    case "through_link":
      return prose`dux cannot tell who made it: it is reached through a link into or out of dux's own worktree folder.`
    case "records_unread":
      return prose`dux cannot tell who made it: dux could not read its records of the worktrees it made.`
    case "made_here_once":
      return prose`dux made a worktree here once, and cannot tell who made this one.`
    case "folder_unread":
      return prose`dux cannot tell who made it: dux made a worktree here, and this folder did not answer when dux looked.`
    default:
      return assertNever(doubt)
  }
}

/** What dux knows of a worktree's uncommitted files; mirrors `dux_core::worktree_manager::DirtyState`. */
export type WorktreeDirt =
  | { state: "clean" }
  | { state: "dirty"; files: number | null }
  | { state: "unchecked"; reason: string }
  | { state: "no_folder" }

// The confirmation of removing a worktree whose maker dux cannot tell; mirrors
// `dux_core::worktree_manager::unknown_maker_removal_prose` (pinned by `prose_cross_language.json`).
export function unknownMakerRemovalProse(
  path: string,
  branch: string | null,
  dirt: WorktreeDirt,
): Prose {
  if (dirt.state === "no_folder") return goneFolderRemovalProse(path, branch)
  const lead = prose`dux cannot tell whether you or dux made the worktree at ${chip(path)}, so it may hold your work. `
  const files = ((): string => {
    switch (dirt.state) {
      case "clean":
        return "It has no uncommitted files. "
      case "dirty":
        return dirt.files === 1
          ? "It has 1 uncommitted file, and removing the worktree deletes it. "
          : dirt.files === null
            ? "It has uncommitted files, and removing the worktree deletes them. "
            : `It has ${dirt.files} uncommitted files, and removing the worktree deletes them. `
      case "unchecked":
        return `dux could not count its uncommitted files (${dirt.reason.replace(/\.+$/, "")}), so removing the worktree may delete work. `
      default:
        return assertNever(dirt)
    }
  })()
  const fate =
    branch === null
      ? prose`It has no branch checked out, so no branch goes with it.`
      : prose`Its branch ${chip(branch)} is kept: dux deletes only branches it knows it created.`
  return prose`${lead}${files}${fate}`
}

// The confirmation before removing a worktree whose folder is not there, whoever made it;
// mirrors `dux_core::worktree_manager::gone_folder_removal_prose`.
export function goneFolderRemovalProse(path: string, branch: string | null): Prose {
  const lead = prose`The folder of the worktree at ${chip(path)} is not there; it may be on a disk that is not mounted. Removing the worktree only unregisters it from git, deleting git's own entry for it; nothing in your folders is touched. `
  const fate =
    branch === null ? prose`It has no branch checked out.` : prose`Its branch ${chip(branch)} stays.`
  return prose`${lead}${fate}`
}
