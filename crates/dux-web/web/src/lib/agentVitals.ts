// Pure model builder for the "full vitals" agent tooltip, shared by the collapsed icon rail
// and the expanded sidebar agent rows (components/AgentVitalsTooltip.tsx).

import { changedFileCount } from "@/lib/changedFiles"
import { formatRegularCount } from "@/lib/formatRegularCount"
import { stateWord } from "@/lib/flatList"
import type { ChangesSlice } from "@/lib/store"
import type { SessionView } from "@/lib/types"
import {
  folderWorkspace,
  projectWorktree,
  sessionLabel,
} from "@/lib/agentWorkspace"

export interface AgentVitalsRow {
  key: string
  label: string
  value: string
  mono?: boolean
}

export interface AgentVitalsModel {
  name: string
  provider: string
  statusLabel: string
  statusColorClass: string
  projectName: string
  rows: AgentVitalsRow[]
}

// Null for a single-tab agent since the status line already shows its liveness.
function tabsSummary(session: SessionView): string | null {
  const total = session.tabs.length
  if (total <= 1) return null
  const live = session.tabs.filter((t) => t.has_live_process).length
  return `${live} of ${total} live`
}

// The tabs' providers in first-appearance order, each counted when it holds more than one
// tab (`claude (2), codex`). Tab provider strings arrive already resolved.
export function providersSummary(session: SessionView): string {
  if (session.tabs.length === 0) return session.provider
  const counts = new Map<string, number>()
  for (const tab of session.tabs) {
    counts.set(tab.provider, (counts.get(tab.provider) ?? 0) + 1)
  }
  return [...counts.entries()]
    .map(([name, n]) => (n > 1 ? `${name} (${n})` : name))
    .join(", ")
}

function branchValue(session: SessionView): string | null {
  const worktree = projectWorktree(session.workspace)
  if (!worktree) return null
  if (
    worktree.initial_branch &&
    worktree.initial_branch !== worktree.branch_name
  ) {
    return `${worktree.initial_branch} → ${worktree.branch_name}`
  }
  return worktree.branch_name
}

/** Returns the loaded changed-file count only when `changes` belongs to `sessionId`, else `null`. */
export function changesCountFor(
  changes: ChangesSlice | null | undefined,
  sessionId: string,
): number | null {
  if (changes?.sessionId !== sessionId || changes.phase !== "loaded") {
    return null
  }
  // A folded folder counts the files inside it, not one.
  return [...changes.staged, ...changes.unstaged].reduce(
    (sum, file) => sum + changedFileCount(file),
    0,
  )
}

export function buildAgentVitals(
  session: SessionView,
  projectName: string,
  changesCount: number | null,
): AgentVitalsModel {
  const rows: AgentVitalsRow[] = []

  const branch = branchValue(session)
  if (branch) rows.push({ key: "branch", label: "Branch", value: branch, mono: true })

  const worktree = projectWorktree(session.workspace)
  if (
    worktree &&
    worktree.source_branch &&
    worktree.source_branch !== worktree.branch_name
  ) {
    rows.push({
      key: "source",
      label: "Source",
      value: worktree.source_branch,
      mono: true,
    })
  }

  // Standalone gets a folder row; managed intentionally omits worktree (the branch row identifies it).
  const folder = folderWorkspace(session.workspace)
  if (folder) {
    rows.push({
      key: "folder",
      label: "Folder",
      value: folder.folder_label,
      mono: true,
    })
  }

  if (changesCount !== null && changesCount > 0) {
    rows.push({
      key: "changes",
      label: "Changes",
      value: formatRegularCount(changesCount, "file"),
    })
  }

  const tabs = tabsSummary(session)
  if (tabs) rows.push({ key: "tabs", label: "Tabs", value: tabs })

  if (session.pr) {
    rows.push({
      key: "pr",
      label: "PR",
      value: `#${session.pr.number} ${session.pr.state}`,
    })
  }

  const word = stateWord(session)
  return {
    name: sessionLabel(session),
    provider: providersSummary(session),
    statusLabel: word.label,
    statusColorClass: word.className,
    projectName,
    rows,
  }
}
