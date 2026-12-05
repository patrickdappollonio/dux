// Recreate-working-copy rules and confirmation prose.
// Mirrors `dux_core::working_copy::recreate_confirm_body`.

import {
  type AgentWorkspaceWire,
  type RecreateWire,
  type RunningTabs,
  matchWorkspace,
} from "./agentWorkspace"
import { chip, type Prose, proseText, quotedChip } from "./prose"

/** Whether the recreate action is available: only a managed working copy
 * whose worktree is missing; standalone folders are never recreated. */
export function canRecreateWorkingCopy(workspace: AgentWorkspaceWire): boolean {
  return matchWorkspace(workspace, {
    managed: (w) => w.worktree_missing === true,
    folder: () => false,
  })
}

/** The CLIs whose running tab follows a recreated working copy by itself,
 * mirroring `FOLDER_FOLLOWING_CLIS` in dux-core's `working_copy`. */
const FOLDER_FOLLOWING_CLIS = ["claude", "grok"]

/** Returns the server's `recreate` view, or falls back to the agent's
 * provider with no restart offer for servers that omit the field. */
export function recreateView(
  workspace: Extract<AgentWorkspaceWire, { kind: "managed" }>,
  provider: string,
): RecreateWire {
  if (workspace.recreate) return workspace.recreate
  const running: RunningTabs = { follows: [], restartable: [], left_running: [] }
  if (FOLDER_FOLLOWING_CLIS.includes(provider.toLowerCase()))
    running.follows.push(provider)
  else if (workspace.conversation_resumes === true)
    running.restartable.push(provider)
  else running.left_running.push(provider)
  return { running, restart_offer: [] }
}

function providerName(provider: string): string {
  return provider.charAt(0).toUpperCase() + provider.slice(1)
}

function distinctNames(providers: string[]): string[] {
  const names: string[] = []
  for (const provider of providers) {
    const name = providerName(provider)
    if (!names.includes(name)) names.push(name)
  }
  return names
}

function providersJoined(names: string[], last: string): Prose {
  return names.flatMap((name, index): Prose => {
    if (index === 0) return [chip(name)]
    return [index === names.length - 1 ? last : ", ", chip(name)]
  })
}

function sentences(parts: Prose[]): Prose {
  return parts
    .filter((part) => part.length > 0)
    .flatMap((part, index) => (index === 0 ? part : [" ", ...part]))
}

function leftRunningProse(providers: string[]): Prose {
  return [
    "A running ",
    ...providersJoined(distinctNames(providers), " or "),
    " tab is left running, because restarting it would lose its " +
      "conversation; if it cannot follow the folder, stop it and start it " +
      "again yourself.",
  ]
}

/** Plain-text running-tab clause for the recreate dialog.
 * Mirrors `dux_core::working_copy::recreate_running_tab_clause`. */
export function recreateRunningTabClause(running: RunningTabs): string {
  return proseText(recreateRunningTabProse(running))
}

function recreateRunningTabProse(running: RunningTabs): Prose {
  const parts: Prose[] = []
  if (running.follows.length > 0)
    parts.push([
      "A running ",
      ...providersJoined(distinctNames(running.follows), " or "),
      " tab keeps working in the recreated copy by itself.",
    ])
  if (running.restartable.length > 0)
    parts.push([
      "A running ",
      ...providersJoined(distinctNames(running.restartable), " or "),
      " tab cannot follow the folder by itself; restarting it continues its " +
        "conversation in the recreated copy.",
    ])
  if (running.left_running.length > 0)
    parts.push(leftRunningProse(running.left_running))
  return sentences(parts)
}

/** Restart checkbox label; mirrors `dux_core::working_copy::recreate_restart_checkbox_prose`.
 * Takes one entry per tab so duplicate providers still read plural. */
export function recreateRestartCheckboxProse(restartable: string[]): Prose {
  return [
    "Restart the ",
    ...providersJoined(distinctNames(restartable), " and "),
    restartable.length === 1
      ? " tab so it continues in the new copy"
      : " tabs so they continue in the new copy",
  ]
}

/** Recreate confirmation body; mirrors `dux_core::working_copy::recreate_confirm_prose`
 * (pinned by `crates/dux-core/tests/fixtures/prose_cross_language.json`). */
export function recreateConfirmProse(
  worktreeLabel: string,
  branchName: string,
  sourceBranch: string,
  conversationResumes: boolean,
  running: RunningTabs,
): Prose {
  const conversation = conversationResumes
    ? `The conversation may resume, because the agent's CLI keys its history ` +
      `by directory path and dux recreates the working copy at the same path.`
    : `The conversation will not resume: this agent's CLI has no way to pick ` +
      `a conversation back up, so it starts fresh wherever it runs.`
  return [
    "Recreate the working copy for this agent at ",
    chip(worktreeLabel),
    "?\n\nIf branch ",
    quotedChip(branchName),
    ` still exists locally, dux checks it out there ` +
      `again. If it is gone locally but still on the remote, dux creates it ` +
      `again from `,
    quotedChip(`origin/${branchName}`),
    `, holding everything that had been ` +
      `pushed. If it is gone everywhere, dux creates it again from `,
    quotedChip(sourceBranch),
    `, and the commits that branch held are not coming ` +
      `back.\n\n` +
      `Any code changes that were in the old directory are gone either way: this ` +
      `puts the directory back, not its contents. ${conversation}\n\n`,
    ...recreateRunningTabProse(running),
    ` A terminal still open in the old directory keeps ` +
      `working in a directory that is gone; close it and open one in the ` +
      `recreated copy.`,
  ]
}
